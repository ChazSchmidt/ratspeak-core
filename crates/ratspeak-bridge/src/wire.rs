//! Link requests on the `ratspeak.bridge` destination.
//!
//! Request data and replies are MessagePack values, as a Python peer's request handlers see
//! them; map keys are one-letter strings and unknown keys are ignored.
//!
//! | Path | Request | Reply |
//! |---|---|---|
//! | [`PATH_PAIR`] | `{v: 1, s: bin(10), n: str}` | `{r: "pending"\|"approved"\|"refused"\|"expired", n: str}` or `{e: code}` |
//! | [`PATH_LOGIN`] | `{}` | `{c: bin(16), t: secs}` or `{e: code}` |
//! | [`PATH_PAGE`] | `bin`: the HTTP request head | `bin`: the whole HTTP response, or `{e: code}` |
//!
//! Pairing is polled: the first `/pair` creates a pending request and identical repeats
//! return its state, so the computer answers at once and needs no deferred reply. On the
//! computer, a binary reply goes out as `RequestOutcome::ReplyBytes` and a map as
//! `ReplyValue(encode())`.

use rmpv::Value;

use crate::limits::{
    LOGIN_CODE_LEN, MAX_CONTROL_MESSAGE, MAX_DEVICE_NAME, MAX_ERROR_CODE, MAX_PHONE_NAME,
    MAX_REQUEST, MAX_RESPONSE, SECRET_LEN,
};

/// Pairing: a phone presents the QR secret and waits for approval.
pub const PATH_PAIR: &str = "/pair";
/// A one-time code Safari exchanges for a session.
pub const PATH_LOGIN: &str = "/login";
/// One HTTP request and its response.
pub const PATH_PAGE: &str = "/page";
/// The only message version.
pub const VERSION: u64 = 1;

/// A short refusal, `{e: code}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    /// The requesting identity is not a paired phone.
    Unpaired,
    /// The device is not sharing its page, or no pairing window is open.
    Closed,
    /// The request is malformed, or its secret is wrong.
    Bad,
    /// Another request is in the way; try again later.
    Busy,
    /// No room for another phone or request.
    Full,
    /// An unknown message version.
    Version,
    /// Too large.
    Size,
    /// A code this version does not know.
    Unknown,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unpaired => "unpaired",
            Self::Closed => "closed",
            Self::Bad => "bad",
            Self::Busy => "busy",
            Self::Full => "full",
            Self::Version => "version",
            Self::Size => "size",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(code: &str) -> Self {
        match code {
            "unpaired" => Self::Unpaired,
            "closed" => Self::Closed,
            "bad" => Self::Bad,
            "busy" => Self::Busy,
            "full" => Self::Full,
            "version" => Self::Version,
            "size" => Self::Size,
            _ => Self::Unknown,
        }
    }

    /// `{e: code}`.
    pub fn to_value(self) -> Value {
        map(vec![("e", Value::from(self.as_str()))])
    }

    /// The MessagePack bytes of [`to_value`](Self::to_value).
    pub fn encode(self) -> Vec<u8> {
        encode(&self.to_value())
    }
}

/// Why a message was refused; [`code`](Self::code) is the refusal to send back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    Malformed,
    Version,
    Size,
}

impl WireError {
    pub fn code(self) -> ErrorCode {
        match self {
            Self::Malformed => ErrorCode::Bad,
            Self::Version => ErrorCode::Version,
            Self::Size => ErrorCode::Size,
        }
    }
}

impl core::fmt::Display for WireError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Malformed => "malformed bridge message",
            Self::Version => "unknown bridge message version",
            Self::Size => "bridge message too large",
        })
    }
}

impl std::error::Error for WireError {}

type Result<T> = core::result::Result<T, WireError>;

/// `/pair` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairRequest {
    pub secret: [u8; SECRET_LEN],
    /// The phone's name, shown on the computer for approval.
    pub name: String,
}

impl PairRequest {
    pub fn to_value(&self) -> Value {
        map(vec![
            ("v", Value::from(VERSION)),
            ("s", Value::Binary(self.secret.to_vec())),
            ("n", Value::from(self.name.as_str())),
        ])
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        let fields = fields(value)?;
        check_version(fields, true)?;
        let secret = get(fields, "s")?
            .and_then(|s| s.as_slice())
            .and_then(|s| <[u8; SECRET_LEN]>::try_from(s).ok())
            .ok_or(WireError::Malformed)?;
        let name = name(get(fields, "n")?, MAX_PHONE_NAME)?;
        Ok(Self { secret, name })
    }

    pub fn encode(&self) -> Vec<u8> {
        encode(&self.to_value())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::from_value(&decode(bytes)?)
    }
}

/// Where a pairing request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairState {
    Pending,
    Approved,
    Refused,
    Expired,
}

impl PairState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Refused => "refused",
            Self::Expired => "expired",
        }
    }

    fn parse(state: &str) -> Option<Self> {
        Some(match state {
            "pending" => Self::Pending,
            "approved" => Self::Approved,
            "refused" => Self::Refused,
            "expired" => Self::Expired,
            _ => return None,
        })
    }
}

/// `/pair` reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairReply {
    State {
        state: PairState,
        /// The computer's name, which the phone keeps for its device list.
        name: String,
    },
    Error(ErrorCode),
}

impl PairReply {
    pub fn to_value(&self) -> Value {
        match self {
            Self::State { state, name } => map(vec![
                ("r", Value::from(state.as_str())),
                ("n", Value::from(name.as_str())),
            ]),
            Self::Error(code) => code.to_value(),
        }
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        let fields = fields(value)?;
        if let Some(code) = error(fields)? {
            return Ok(Self::Error(code));
        }
        let state = get(fields, "r")?
            .and_then(Value::as_str)
            .and_then(PairState::parse)
            .ok_or(WireError::Malformed)?;
        let name = name(get(fields, "n")?, MAX_DEVICE_NAME)?;
        Ok(Self::State { state, name })
    }

    pub fn encode(&self) -> Vec<u8> {
        encode(&self.to_value())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::from_value(&decode(bytes)?)
    }
}

/// `/login` request: an empty map (nil is accepted too).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LoginRequest;

impl LoginRequest {
    pub fn to_value(&self) -> Value {
        Value::Map(Vec::new())
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        if value.is_nil() {
            return Ok(Self);
        }
        check_version(fields(value)?, false)?;
        Ok(Self)
    }

    pub fn encode(&self) -> Vec<u8> {
        encode(&self.to_value())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::from_value(&decode(bytes)?)
    }
}

/// `/login` reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginReply {
    Code {
        code: [u8; LOGIN_CODE_LEN],
        /// Seconds the code lasts.
        ttl: u32,
    },
    Error(ErrorCode),
}

impl LoginReply {
    pub fn to_value(&self) -> Value {
        match self {
            Self::Code { code, ttl } => map(vec![
                ("c", Value::Binary(code.to_vec())),
                ("t", Value::from(*ttl)),
            ]),
            Self::Error(code) => code.to_value(),
        }
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        let fields = fields(value)?;
        if let Some(code) = error(fields)? {
            return Ok(Self::Error(code));
        }
        let code = get(fields, "c")?
            .and_then(|c| c.as_slice())
            .and_then(|c| <[u8; LOGIN_CODE_LEN]>::try_from(c).ok())
            .ok_or(WireError::Malformed)?;
        let ttl = get(fields, "t")?
            .and_then(Value::as_u64)
            .and_then(|t| u32::try_from(t).ok())
            .ok_or(WireError::Malformed)?;
        Ok(Self::Code { code, ttl })
    }

    pub fn encode(&self) -> Vec<u8> {
        encode(&self.to_value())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::from_value(&decode(bytes)?)
    }
}

/// `/page` request data: the request head as `bin`.
pub fn page_request_value(head: &[u8]) -> Result<Value> {
    if head.len() > MAX_REQUEST {
        return Err(WireError::Size);
    }
    Ok(Value::Binary(head.to_vec()))
}

/// The request head a `/page` request carries.
pub fn page_request_from_value(value: &Value) -> Result<&[u8]> {
    let head = match value {
        Value::Binary(head) => head.as_slice(),
        _ => return Err(WireError::Malformed),
    };
    if head.len() > MAX_REQUEST {
        return Err(WireError::Size);
    }
    Ok(head)
}

/// `/page` reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageReply {
    /// The whole HTTP response.
    Http(Vec<u8>),
    Error(ErrorCode),
}

/// A response at least this long is worth packing.
const PACK_FROM: usize = 256;

impl PageReply {
    /// What the computer sends for `response`: the bytes as they are, or raw DEFLATE of them
    /// under `z` when that is smaller, so headers and page cross the mesh compressed.
    pub fn packed(response: Vec<u8>) -> Value {
        if response.len() >= PACK_FROM {
            let packed = miniz_oxide::deflate::compress_to_vec(&response, 9);
            if packed.len() < response.len() {
                return Value::Map(vec![(Value::from("z"), Value::Binary(packed))]);
            }
        }
        Value::Binary(response)
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Http(response) => Value::Binary(response.clone()),
            Self::Error(code) => code.to_value(),
        }
    }

    pub fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Binary(response) if response.len() > MAX_RESPONSE => Err(WireError::Size),
            Value::Binary(response) if response.starts_with(b"HTTP/1.") => Ok(Self::Http(response)),
            Value::Map(_) => {
                let fields = fields(&value)?;
                if let Some(packed) = get(fields, "z")? {
                    let Value::Binary(packed) = packed else {
                        return Err(WireError::Malformed);
                    };
                    // Bounded, so a small packed reply cannot unpack into an unbounded one.
                    let response =
                        miniz_oxide::inflate::decompress_to_vec_with_limit(packed, MAX_RESPONSE)
                            .map_err(|_| WireError::Size)?;
                    return if response.starts_with(b"HTTP/1.") {
                        Ok(Self::Http(response))
                    } else {
                        Err(WireError::Malformed)
                    };
                }
                match error(fields)? {
                    Some(code) => Ok(Self::Error(code)),
                    None => Err(WireError::Malformed),
                }
            }
            _ => Err(WireError::Malformed),
        }
    }
}

/// MessagePack bytes of one value.
pub fn encode(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    rmpv::encode::write_value(&mut out, value).expect("writing to a Vec");
    out
}

/// Exactly one control message of at most [`MAX_CONTROL_MESSAGE`] bytes.
pub fn decode(bytes: &[u8]) -> Result<Value> {
    if bytes.len() > MAX_CONTROL_MESSAGE {
        return Err(WireError::Size);
    }
    let mut rest = bytes;
    let value =
        rmpv::decode::read_value_with_max_depth(&mut rest, 8).map_err(|_| WireError::Malformed)?;
    if !rest.is_empty() {
        return Err(WireError::Malformed);
    }
    Ok(value)
}

fn map(entries: Vec<(&str, Value)>) -> Value {
    Value::Map(
        entries
            .into_iter()
            .map(|(k, v)| (Value::from(k), v))
            .collect(),
    )
}

const MAX_FIELDS: usize = 8;

fn fields(value: &Value) -> Result<&[(Value, Value)]> {
    match value {
        Value::Map(fields) if fields.len() <= MAX_FIELDS => Ok(fields),
        Value::Map(_) => Err(WireError::Size),
        _ => Err(WireError::Malformed),
    }
}

/// The value under `key`; a repeated key is malformed.
fn get<'a>(fields: &'a [(Value, Value)], key: &str) -> Result<Option<&'a Value>> {
    let mut found = None;
    for (k, v) in fields {
        if k.as_str() == Some(key) {
            if found.is_some() {
                return Err(WireError::Malformed);
            }
            found = Some(v);
        }
    }
    Ok(found)
}

fn check_version(fields: &[(Value, Value)], required: bool) -> Result<()> {
    match get(fields, "v")? {
        None if required => Err(WireError::Malformed),
        None => Ok(()),
        Some(v) => match v.as_u64() {
            Some(VERSION) => Ok(()),
            Some(_) => Err(WireError::Version),
            None if v.is_i64() => Err(WireError::Version),
            None => Err(WireError::Malformed),
        },
    }
}

fn error(fields: &[(Value, Value)]) -> Result<Option<ErrorCode>> {
    match get(fields, "e")? {
        None => Ok(None),
        Some(Value::String(code)) => match code.as_str() {
            Some(code) if code.len() <= MAX_ERROR_CODE => Ok(Some(ErrorCode::parse(code))),
            _ => Err(WireError::Malformed),
        },
        Some(_) => Err(WireError::Malformed),
    }
}

/// A display name: nonempty, at most `max` bytes, no control characters.
fn name(value: Option<&Value>, max: usize) -> Result<String> {
    let name = value.and_then(Value::as_str).ok_or(WireError::Malformed)?;
    if name.len() > max {
        return Err(WireError::Size);
    }
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(WireError::Malformed);
    }
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> PairRequest {
        PairRequest {
            secret: *b"0123456789",
            name: "Ada’s iPhone".into(),
        }
    }

    #[test]
    fn pair_request_round_trips_with_short_keys() {
        let bytes = pair().encode();
        // {"v": 1, "s": bin8(10), "n": str}
        assert_eq!(&bytes[..6], &[0x83, 0xa1, b'v', 0x01, 0xa1, b's']);
        assert_eq!(PairRequest::decode(&bytes), Ok(pair()));
    }

    #[test]
    fn pair_request_refusals() {
        let mut v2 = pair().to_value();
        if let Value::Map(fields) = &mut v2 {
            fields[0].1 = Value::from(2);
        }
        assert_eq!(PairRequest::from_value(&v2), Err(WireError::Version));
        assert_eq!(WireError::Version.code(), ErrorCode::Version);

        let no_version = map(vec![
            ("s", Value::Binary(vec![0; 10])),
            ("n", Value::from("a")),
        ]);
        assert_eq!(
            PairRequest::from_value(&no_version),
            Err(WireError::Malformed)
        );

        for name in ["", "  ", "a\nb", "\u{7}"] {
            let request = PairRequest {
                name: name.into(),
                ..pair()
            };
            assert_eq!(
                PairRequest::decode(&request.encode()),
                Err(WireError::Malformed),
                "{name:?}"
            );
        }
        let long = PairRequest {
            name: "x".repeat(MAX_PHONE_NAME + 1),
            ..pair()
        };
        assert_eq!(PairRequest::decode(&long.encode()), Err(WireError::Size));
        let longest = PairRequest {
            name: "x".repeat(MAX_PHONE_NAME),
            ..pair()
        };
        assert_eq!(PairRequest::decode(&longest.encode()), Ok(longest));

        let short_secret = map(vec![
            ("v", Value::from(1)),
            ("s", Value::Binary(vec![0; 9])),
            ("n", Value::from("a")),
        ]);
        assert_eq!(
            PairRequest::from_value(&short_secret),
            Err(WireError::Malformed)
        );
        let mut repeated = pair().to_value();
        if let Value::Map(fields) = &mut repeated {
            fields.push((Value::from("n"), Value::from("b")));
        }
        assert_eq!(
            PairRequest::from_value(&repeated),
            Err(WireError::Malformed)
        );
        let mut extra = pair().to_value();
        if let Value::Map(fields) = &mut extra {
            fields.push((Value::from("z"), Value::from(9)));
        }
        assert_eq!(
            PairRequest::from_value(&extra),
            Ok(pair()),
            "unknown keys are ignored"
        );
        assert_eq!(
            PairRequest::from_value(&Value::from(1)),
            Err(WireError::Malformed)
        );
        assert_eq!(PairRequest::decode(&[0xc1]), Err(WireError::Malformed));
        assert_eq!(PairRequest::decode(&[0u8; 300]), Err(WireError::Size));
        let mut trailing = pair().encode();
        trailing.push(0xc0);
        assert_eq!(PairRequest::decode(&trailing), Err(WireError::Malformed));
    }

    #[test]
    fn pair_reply_round_trips() {
        for state in [
            PairState::Pending,
            PairState::Approved,
            PairState::Refused,
            PairState::Expired,
        ] {
            let reply = PairReply::State {
                state,
                name: "Studio Mac".into(),
            };
            assert_eq!(PairReply::decode(&reply.encode()), Ok(reply));
        }
        for code in [
            ErrorCode::Unpaired,
            ErrorCode::Closed,
            ErrorCode::Bad,
            ErrorCode::Busy,
        ] {
            assert_eq!(
                PairReply::decode(&PairReply::Error(code).encode()),
                Ok(PairReply::Error(code))
            );
        }
        let novel = map(vec![("e", Value::from("later"))]);
        assert_eq!(
            PairReply::from_value(&novel),
            Ok(PairReply::Error(ErrorCode::Unknown))
        );
        let unknown_state = map(vec![("r", Value::from("maybe")), ("n", Value::from("x"))]);
        assert_eq!(
            PairReply::from_value(&unknown_state),
            Err(WireError::Malformed)
        );
    }

    #[test]
    fn login_messages() {
        assert_eq!(LoginRequest.encode(), vec![0x80]);
        assert_eq!(LoginRequest::decode(&[0x80]), Ok(LoginRequest));
        assert_eq!(LoginRequest::decode(&[0xc0]), Ok(LoginRequest));
        assert_eq!(
            LoginRequest::from_value(&map(vec![("v", Value::from(1))])),
            Ok(LoginRequest)
        );
        assert_eq!(
            LoginRequest::from_value(&map(vec![("v", Value::from(3))])),
            Err(WireError::Version)
        );
        assert_eq!(
            LoginRequest::from_value(&Value::from("x")),
            Err(WireError::Malformed)
        );

        let reply = LoginReply::Code {
            code: [7; 16],
            ttl: 60,
        };
        assert_eq!(LoginReply::decode(&reply.encode()), Ok(reply));
        let error = LoginReply::Error(ErrorCode::Unpaired);
        assert_eq!(error.encode(), ErrorCode::Unpaired.encode());
        assert_eq!(LoginReply::decode(&error.encode()), Ok(error));
        let short = map(vec![
            ("c", Value::Binary(vec![1; 15])),
            ("t", Value::from(60)),
        ]);
        assert_eq!(LoginReply::from_value(&short), Err(WireError::Malformed));
    }

    #[test]
    fn page_messages() {
        let head = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
        let value = page_request_value(head).unwrap();
        assert_eq!(page_request_from_value(&value), Ok(&head[..]));
        assert_eq!(
            page_request_value(&[0; MAX_REQUEST + 1]),
            Err(WireError::Size)
        );
        assert_eq!(
            page_request_from_value(&Value::Binary(vec![0; MAX_REQUEST + 1])),
            Err(WireError::Size)
        );
        assert_eq!(
            page_request_from_value(&Value::from("GET /")),
            Err(WireError::Malformed)
        );

        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec();
        let reply = PageReply::Http(response.clone());
        assert_eq!(PageReply::from_value(reply.to_value()), Ok(reply));
        assert_eq!(
            PageReply::from_value(ErrorCode::Closed.to_value()),
            Ok(PageReply::Error(ErrorCode::Closed))
        );
        assert_eq!(
            PageReply::from_value(Value::Binary(b"<html>".to_vec())),
            Err(WireError::Malformed)
        );
        let mut huge = response;
        huge.resize(MAX_RESPONSE + 1, b'a');
        assert_eq!(
            PageReply::from_value(Value::Binary(huge)),
            Err(WireError::Size)
        );
        assert_eq!(
            PageReply::from_value(Value::Map(vec![])),
            Err(WireError::Malformed)
        );
    }

    #[test]
    fn decoding_arbitrary_bytes_never_panics() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let base = pair().encode();
        for _ in 0..20_000 {
            let mut bytes = base.clone();
            for _ in 0..(next() % 4 + 1) {
                let at = (next() as usize) % bytes.len();
                bytes[at] = next() as u8;
            }
            bytes.truncate((next() as usize) % (bytes.len() + 1));
            let _ = PairRequest::decode(&bytes);
            let _ = PairReply::decode(&bytes);
            let _ = LoginReply::decode(&bytes);
            let _ = LoginRequest::decode(&bytes);
        }
    }
}
