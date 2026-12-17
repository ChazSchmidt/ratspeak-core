//! Length-prefixed frames: `u32` big-endian length, one kind byte, payload.
//! Messages are JSON; binary frames carry attachment bytes for a call id, and
//! stream frames a stream's data (audio, protocol 1.1).
//! A message can carry a secret, so every buffer that held one is zeroized
//! when it is dropped, consumed or outgrown.

use std::io;

use serde::Serialize;
use serde::de::DeserializeOwned;
use zeroize::{Zeroize, Zeroizing};

/// Upper bound for one frame; larger transfers are chunked by the caller.
pub const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;

const KIND_MESSAGE: u8 = 1;
const KIND_BINARY: u8 = 2;
const KIND_STREAM: u8 = 3;
const HEADER_LEN: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    Message(Zeroizing<Vec<u8>>),
    Binary {
        id: u64,
        data: Vec<u8>,
    },
    /// Either direction, after the welcome, between peers that speak 1.1.
    Stream {
        stream: u32,
        data: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("frame of {0} bytes exceeds the limit")]
    TooLarge(usize),
    #[error("unknown frame kind {0}")]
    UnknownKind(u8),
    #[error("malformed frame")]
    Malformed,
    #[error("invalid message: {0}")]
    Json(String),
}

impl Frame {
    pub fn message<T: Serialize>(message: &T) -> Result<Self, FrameError> {
        let mut bytes = Zeroizing::new(Vec::new());
        serde_json::to_writer(Grow(&mut bytes), message)
            .map_err(|error| FrameError::Json(error.to_string()))?;
        Ok(Self::Message(bytes))
    }

    pub fn parse<T: DeserializeOwned>(&self) -> Result<T, FrameError> {
        match self {
            Self::Message(bytes) => {
                serde_json::from_slice(bytes).map_err(|error| FrameError::Json(error.to_string()))
            }
            Self::Binary { .. } | Self::Stream { .. } => Err(FrameError::Malformed),
        }
    }

    /// Bytes on the wire, header included.
    pub fn wire_len(&self) -> usize {
        HEADER_LEN + self.body_len()
    }

    fn body_len(&self) -> usize {
        match self {
            Self::Message(bytes) => 1 + bytes.len(),
            Self::Binary { data, .. } => 1 + 8 + data.len(),
            Self::Stream { data, .. } => 1 + 4 + data.len(),
        }
    }

    pub fn encode(&self, max_len: usize) -> Result<Zeroizing<Vec<u8>>, FrameError> {
        let body_len = self.body_len();
        if body_len > max_len || u32::try_from(body_len).is_err() {
            return Err(FrameError::TooLarge(body_len));
        }
        let mut out = Zeroizing::new(Vec::with_capacity(HEADER_LEN + body_len));
        out.extend_from_slice(&(body_len as u32).to_be_bytes());
        match self {
            Self::Message(bytes) => {
                out.push(KIND_MESSAGE);
                out.extend_from_slice(bytes);
            }
            Self::Binary { id, data } => {
                out.push(KIND_BINARY);
                out.extend_from_slice(&id.to_be_bytes());
                out.extend_from_slice(data);
            }
            Self::Stream { stream, data } => {
                out.push(KIND_STREAM);
                out.extend_from_slice(&stream.to_be_bytes());
                out.extend_from_slice(data);
            }
        }
        Ok(out)
    }
}

/// Appends like `extend_from_slice`, except that a full buffer moves to a
/// larger one and the old one is zeroized rather than freed as it is.
fn extend(buf: &mut Vec<u8>, bytes: &[u8]) {
    if buf.capacity() - buf.len() < bytes.len() {
        let needed = buf.len() + bytes.len();
        let mut grown = Vec::with_capacity(needed.max(buf.capacity() * 2).max(64));
        grown.extend_from_slice(buf);
        buf.zeroize();
        *buf = grown;
    }
    buf.extend_from_slice(bytes);
}

/// Serializes through [`extend`].
struct Grow<'a>(&'a mut Vec<u8>);

impl io::Write for Grow<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        extend(self.0, bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Incremental decoder for a byte stream. Frames are taken out as soon as
/// they are complete, so it holds at most one partial frame plus the last read.
pub struct FrameDecoder {
    buf: Zeroizing<Vec<u8>>,
    max_len: usize,
}

impl FrameDecoder {
    pub fn new(max_len: usize) -> Self {
        Self {
            buf: Zeroizing::new(Vec::new()),
            max_len,
        }
    }

    pub fn push(&mut self, bytes: &[u8]) {
        extend(&mut self.buf, bytes);
    }

    /// True between frames, when a closed stream lost nothing.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// The next complete frame, `None` until one is buffered. An error leaves
    /// the stream unusable; the caller drops the connection.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, FrameError> {
        let Some(header) = self.buf.get(..HEADER_LEN) else {
            return Ok(None);
        };
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if len == 0 {
            return Err(FrameError::Malformed);
        }
        if len > self.max_len {
            return Err(FrameError::TooLarge(len));
        }
        let end = HEADER_LEN + len;
        if self.buf.len() < end {
            return Ok(None);
        }
        let body = &self.buf[HEADER_LEN..end];
        let frame = match body[0] {
            KIND_MESSAGE => Frame::Message(Zeroizing::new(body[1..].to_vec())),
            KIND_BINARY => {
                let id_bytes: [u8; 8] = body
                    .get(1..9)
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or(FrameError::Malformed)?;
                Frame::Binary {
                    id: u64::from_be_bytes(id_bytes),
                    data: body[9..].to_vec(),
                }
            }
            KIND_STREAM => {
                let stream_bytes: [u8; 4] = body
                    .get(1..5)
                    .and_then(|bytes| bytes.try_into().ok())
                    .ok_or(FrameError::Malformed)?;
                Frame::Stream {
                    stream: u32::from_be_bytes(stream_bytes),
                    data: body[5..].to_vec(),
                }
            }
            kind => return Err(FrameError::UnknownKind(kind)),
        };
        self.consume(end);
        Ok(Some(frame))
    }

    /// Drops the first `n` bytes and zeroes where the rest used to end.
    fn consume(&mut self, n: usize) {
        let rest = self.buf.len() - n;
        self.buf.copy_within(n.., 0);
        self.buf[rest..].zeroize();
        self.buf.truncate(rest);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::ClientMessage;

    #[test]
    fn frames_round_trip_across_split_reads() {
        let message = ClientMessage::Shutdown {
            reason: "upgrade".into(),
        };
        let mut stream = Frame::message(&message)
            .unwrap()
            .encode(MAX_FRAME_LEN)
            .unwrap();
        stream.extend_from_slice(
            &Frame::Binary {
                id: 42,
                data: vec![1, 2, 3],
            }
            .encode(MAX_FRAME_LEN)
            .unwrap(),
        );
        let audio = Frame::Stream {
            stream: 0x0102_0304,
            data: vec![9; 1920],
        };
        let audio_bytes = audio.encode(MAX_FRAME_LEN).unwrap();
        assert_eq!(audio_bytes[..9], [0, 0, 7, 133, 3, 1, 2, 3, 4]);
        assert_eq!(audio.wire_len(), audio_bytes.len());
        stream.extend_from_slice(&audio_bytes);

        let mut decoder = FrameDecoder::new(MAX_FRAME_LEN);
        let (first, second) = stream.split_at(3);
        decoder.push(first);
        assert_eq!(decoder.next_frame().unwrap(), None);
        decoder.push(second);
        let frame = decoder.next_frame().unwrap().unwrap();
        assert_eq!(frame.parse::<ClientMessage>().unwrap(), message);
        assert_eq!(
            decoder.next_frame().unwrap(),
            Some(Frame::Binary {
                id: 42,
                data: vec![1, 2, 3]
            })
        );
        assert_eq!(decoder.next_frame().unwrap(), Some(audio));
        assert_eq!(decoder.next_frame().unwrap(), None);
    }

    #[test]
    fn a_taken_frame_leaves_nothing_behind_in_the_decoder() {
        let secret = b"decoder secret 3b7f";
        let bytes = Frame::message(&json!({ "passcode": "decoder secret 3b7f" }))
            .unwrap()
            .encode(MAX_FRAME_LEN)
            .unwrap();
        let mut decoder = FrameDecoder::new(MAX_FRAME_LEN);
        decoder.push(&bytes);
        decoder.push(&[0, 0]);
        let written = decoder.buf.len();
        assert!(decoder.next_frame().unwrap().is_some());
        let rest = decoder.buf.len();
        // SAFETY: these bytes were written by `push`; truncating keeps them initialized.
        let behind =
            unsafe { std::slice::from_raw_parts(decoder.buf.as_ptr().add(rest), written - rest) };
        assert!(!behind.windows(secret.len()).any(|window| window == secret));
    }

    #[test]
    fn oversized_and_malformed_frames_are_rejected() {
        let big = Frame::message(&json!({"blob": "x".repeat(64)})).unwrap();
        assert!(matches!(big.encode(16), Err(FrameError::TooLarge(_))));

        let mut decoder = FrameDecoder::new(16);
        decoder.push(&1024u32.to_be_bytes());
        assert_eq!(decoder.next_frame(), Err(FrameError::TooLarge(1024)));

        let mut decoder = FrameDecoder::new(MAX_FRAME_LEN);
        decoder.push(&[0, 0, 0, 2, 9, 0]);
        assert_eq!(decoder.next_frame(), Err(FrameError::UnknownKind(9)));

        let mut decoder = FrameDecoder::new(MAX_FRAME_LEN);
        decoder.push(&[0, 0, 0, 3, KIND_BINARY, 0, 0]);
        assert_eq!(decoder.next_frame(), Err(FrameError::Malformed));

        let mut decoder = FrameDecoder::new(MAX_FRAME_LEN);
        decoder.push(&[0, 0, 0, 4, KIND_STREAM, 0, 0, 1]);
        assert_eq!(decoder.next_frame(), Err(FrameError::Malformed));
    }
}
