//! An audio device in another process. The app that holds the microphone and
//! speaker attaches over its host connection, and the host records and plays
//! through it: signed 16-bit little-endian PCM, mono, 48 kHz, in 20 ms
//! frames. A host without audio of its own (a phone) uses nothing else.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use ratspeak_api::voice::{
    AudioClose, AudioCloseReason, AudioDeviceStats, AudioOpen, AudioPurpose,
};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u16 = 1;
pub const FRAME_MS: u32 = 20;
pub const FRAME_SAMPLES: usize = (SAMPLE_RATE * FRAME_MS / 1_000) as usize;
pub const FRAME_BYTES: usize = FRAME_SAMPLES * 2;

/// The attached device's connection, as the host reaches it. Calls never
/// block: a full connection drops what it cannot take.
pub trait DeviceLink: Send + Sync {
    /// Sends `audio_open`; false when the connection could not take it.
    fn open(&self, open: &AudioOpen) -> bool;
    fn close(&self, close: &AudioClose);
    /// One frame of `stream`; false when it was dropped.
    fn send(&self, stream: u32, frame: Vec<u8>) -> bool;
}

/// Takes each recorded frame, on the connection's task; it must not block.
pub type Capture = Box<dyn FnMut(&[i16]) + Send>;

/// Runs once when the device says the system took its audio.
type Interruption = Box<dyn FnOnce() + Send>;

/// Nothing attached can record or play now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoDevice;

/// The host's audio device, if an app attached one, and the streams open on
/// it. Cloning shares it.
#[derive(Clone, Default)]
pub struct AudioDevices(Arc<Mutex<Registry>>);

#[derive(Default)]
struct Registry {
    device: Option<Device>,
    last_stream: u32,
    last_session: u64,
    sessions: BTreeMap<u64, Session>,
}

struct Device {
    connection: u64,
    link: Arc<dyn DeviceLink>,
}

struct Session {
    purpose: AudioPurpose,
    capture: Option<Capture>,
    playback: bool,
    /// The streams on the device now; `None` while there is none.
    open: Option<Streams>,
    played: Arc<AtomicU64>,
    interrupted: Arc<AtomicBool>,
    on_interrupt: Option<Interruption>,
    /// Samples the device recorded into it, across every opening.
    recorded: u64,
    /// Times its streams opened on a device.
    opens: u64,
    /// The device's own counts for the streams open now (`audio_stats`).
    device_stats: Option<AudioDeviceStats>,
}

#[derive(Clone, Copy)]
struct Streams {
    connection: u64,
    stream_in: Option<u32>,
    stream_out: Option<u32>,
}

impl Session {
    /// A call outlives its device: it waits muted for the next one. A voice
    /// message ends with its device.
    fn lasting(&self) -> bool {
        self.purpose == AudioPurpose::Call
    }

    fn close_message(&self, streams: Streams, reason: AudioCloseReason) -> AudioClose {
        AudioClose {
            stream_in: streams.stream_in,
            stream_out: streams.stream_out,
            reason: Some(reason),
        }
    }
}

impl Registry {
    fn next_stream(&mut self) -> u32 {
        self.last_stream = self.last_stream.checked_add(1).unwrap_or(1);
        self.last_stream
    }

    /// Opens `id`'s streams on the attached device; false when it has none or
    /// its connection refused the open.
    fn open_on_device(&mut self, id: u64) -> bool {
        let Some(device) = self.device.as_ref() else {
            return false;
        };
        let (connection, link) = (device.connection, Arc::clone(&device.link));
        let Some(session) = self.sessions.get(&id) else {
            return false;
        };
        let (capture, playback, purpose) =
            (session.capture.is_some(), session.playback, session.purpose);
        session.played.store(0, Ordering::Release);
        let stream_in = capture.then(|| self.next_stream());
        let stream_out = playback.then(|| self.next_stream());
        let opened = link.open(&AudioOpen {
            stream_in,
            stream_out,
            purpose,
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS,
            frame_ms: FRAME_MS,
        });
        if let Some(session) = self.sessions.get_mut(&id) {
            session.opens += u64::from(opened);
            session.device_stats = None;
            session.open = opened.then_some(Streams {
                connection,
                stream_in,
                stream_out,
            });
        }
        opened
    }

    /// The device went: calls wait for the next one, voice messages end.
    fn lose_device(&mut self, reason: Option<AudioCloseReason>) {
        let Some(device) = self.device.take() else {
            return;
        };
        for session in self.sessions.values_mut() {
            let Some(streams) = session.open.take() else {
                continue;
            };
            if let Some(reason) = reason {
                device.link.close(&session.close_message(streams, reason));
            }
            if !session.lasting() {
                session.capture = None;
            }
        }
    }
}

impl AudioDevices {
    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// `connection` becomes the device; the latest attach wins. Calls in
    /// progress open their streams on it.
    pub fn attach(&self, connection: u64, link: Arc<dyn DeviceLink>) {
        let mut registry = self.lock();
        if registry
            .device
            .as_ref()
            .is_some_and(|device| device.connection == connection)
        {
            return;
        }
        registry.lose_device(Some(AudioCloseReason::Replaced));
        registry.device = Some(Device { connection, link });
        let waiting: Vec<u64> = registry
            .sessions
            .iter()
            .filter(|(_, session)| session.lasting() && session.open.is_none())
            .map(|(id, _)| *id)
            .collect();
        for id in waiting {
            registry.open_on_device(id);
        }
    }

    /// Releases the device if `connection` is it: told when it asked (`detach`),
    /// not when its connection closed.
    pub fn detach(&self, connection: u64, asked: bool) {
        let mut registry = self.lock();
        if registry
            .device
            .as_ref()
            .is_some_and(|device| device.connection == connection)
        {
            registry.lose_device(asked.then_some(AudioCloseReason::Detached));
        }
    }

    pub fn is_attached(&self) -> bool {
        self.lock().device.is_some()
    }

    /// A recorded frame from `connection`; ignored unless it is a stream the
    /// host opened there for recording.
    pub fn recorded(&self, connection: u64, stream: u32, pcm: &[u8]) {
        let mut registry = self.lock();
        let Some(session) = registry.sessions.values_mut().find(|session| {
            session.capture.is_some()
                && session.open.is_some_and(|streams| {
                    streams.connection == connection && streams.stream_in == Some(stream)
                })
        }) else {
            return;
        };
        let samples: Vec<i16> = pcm
            .chunks_exact(2)
            .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]))
            .collect();
        session.recorded += samples.len() as u64;
        if let Some(capture) = session.capture.as_mut() {
            capture(&samples);
        }
    }

    /// The device's counts for streams it has open from `connection`; others are ignored.
    pub fn device_stats(&self, connection: u64, stats: AudioDeviceStats) {
        let mut registry = self.lock();
        let names = |streams: Streams| {
            streams.connection == connection
                && ((stats.stream_in.is_some() && streams.stream_in == stats.stream_in)
                    || (stats.stream_out.is_some() && streams.stream_out == stats.stream_out))
        };
        if let Some(session) = registry
            .sessions
            .values_mut()
            .find(|session| session.open.is_some_and(names))
        {
            session.device_stats = Some(stats);
        }
    }

    /// The device lost its audio to the system (a phone call, another app):
    /// a voice message's recording takes no more frames and its playback
    /// ends as if finished. A call carries on.
    pub fn interrupted(&self, connection: u64, stream: u32) {
        let hook = {
            let mut registry = self.lock();
            let Some(session) = registry.sessions.values_mut().find(|session| {
                session.open.is_some_and(|streams| {
                    streams.connection == connection
                        && (streams.stream_in == Some(stream) || streams.stream_out == Some(stream))
                })
            }) else {
                return;
            };
            if session.lasting() {
                return;
            }
            session.interrupted.store(true, Ordering::Release);
            session.capture = None;
            session.on_interrupt.take()
        };
        if let Some(hook) = hook {
            hook();
        }
    }

    /// The device played `frames` of `stream` in all.
    pub fn played(&self, connection: u64, stream: u32, frames: u64) {
        let registry = self.lock();
        if let Some(session) = registry.sessions.values().find(|session| {
            session.open.is_some_and(|streams| {
                streams.connection == connection && streams.stream_out == Some(stream)
            })
        }) {
            session.played.fetch_max(frames, Ordering::AcqRel);
        }
    }

    /// Opens streams for `purpose`: recording into `capture`, playback when
    /// `playback`. A call waits for a device; a voice message needs one now.
    pub fn open(
        &self,
        purpose: AudioPurpose,
        capture: Option<Capture>,
        playback: bool,
    ) -> Result<DeviceAudio, NoDevice> {
        let mut registry = self.lock();
        if purpose != AudioPurpose::Call && registry.device.is_none() {
            return Err(NoDevice);
        }
        registry.last_session += 1;
        let id = registry.last_session;
        let played = Arc::new(AtomicU64::new(0));
        let interrupted = Arc::new(AtomicBool::new(false));
        registry.sessions.insert(
            id,
            Session {
                purpose,
                capture,
                playback,
                open: None,
                played: Arc::clone(&played),
                interrupted: Arc::clone(&interrupted),
                on_interrupt: None,
                recorded: 0,
                opens: 0,
                device_stats: None,
            },
        );
        if !registry.open_on_device(id) && purpose != AudioPurpose::Call {
            registry.sessions.remove(&id);
            return Err(NoDevice);
        }
        Ok(DeviceAudio {
            devices: self.clone(),
            id,
            played,
            interrupted,
            pending: Mutex::new(Vec::with_capacity(FRAME_SAMPLES)),
            sent: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        })
    }

    fn on_interrupt(&self, id: u64, hook: Interruption) {
        if let Some(session) = self.lock().sessions.get_mut(&id) {
            session.on_interrupt = Some(hook);
        }
    }

    fn send(&self, id: u64, frame: Vec<u8>) -> bool {
        let registry = self.lock();
        let Some(streams) = registry.sessions.get(&id).and_then(|session| session.open) else {
            return false;
        };
        match (&registry.device, streams.stream_out) {
            (Some(device), Some(stream)) if device.connection == streams.connection => {
                device.link.send(stream, frame)
            }
            _ => false,
        }
    }

    fn counts(&self, id: u64) -> DeviceCounts {
        self.lock()
            .sessions
            .get(&id)
            .map(|session| DeviceCounts {
                recorded_frames: session.recorded / FRAME_SAMPLES as u64,
                opens: session.opens,
                device: session.device_stats,
            })
            .unwrap_or_default()
    }

    fn is_open(&self, id: u64) -> bool {
        self.lock()
            .sessions
            .get(&id)
            .is_some_and(|session| session.open.is_some())
    }

    fn close(&self, id: u64) {
        let mut registry = self.lock();
        let Some(session) = registry.sessions.remove(&id) else {
            return;
        };
        if let (Some(streams), Some(device)) = (session.open, registry.device.as_ref())
            && device.connection == streams.connection
        {
            device
                .link
                .close(&session.close_message(streams, AudioCloseReason::Ended));
        }
    }
}

/// Streams the host has open, or a call waiting for a device. Dropping it
/// closes them.
pub struct DeviceAudio {
    devices: AudioDevices,
    id: u64,
    played: Arc<AtomicU64>,
    interrupted: Arc<AtomicBool>,
    pending: Mutex<Vec<i16>>,
    sent: AtomicU64,
    refused: AtomicU64,
}

/// What the streams of a [`DeviceAudio`] carried from the device's side.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeviceCounts {
    /// Whole 20 ms frames the device recorded into it, across its openings.
    pub recorded_frames: u64,
    /// Times its streams opened on a device.
    pub opens: u64,
    /// The device's own counts for its current opening.
    pub device: Option<AudioDeviceStats>,
}

/// The frames a device reports played, readable after its streams close.
#[derive(Clone)]
pub struct PlayedFrames(Arc<AtomicU64>);

impl PlayedFrames {
    pub fn get(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

impl DeviceAudio {
    /// Queues samples for playback, sending each whole frame; the rest waits
    /// for more. False when a frame was dropped, with no device to take it or
    /// a connection too full.
    pub fn play(&self, samples: &[i16]) -> bool {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        pending.extend_from_slice(samples);
        let whole = pending.len() / FRAME_SAMPLES * FRAME_SAMPLES;
        let frames: Vec<i16> = pending.drain(..whole).collect();
        drop(pending);
        let mut all_sent = true;
        for frame in frames.chunks(FRAME_SAMPLES) {
            all_sent &= self.send_frame(frame);
        }
        all_sent
    }

    /// Sends what waits for a whole frame, padded with silence.
    pub fn finish(&self) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if pending.is_empty() {
            return;
        }
        pending.resize(FRAME_SAMPLES, 0);
        let frame = std::mem::take(&mut *pending);
        self.send_frame(&frame);
    }

    fn send_frame(&self, samples: &[i16]) -> bool {
        let bytes = samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let sent = self.devices.send(self.id, bytes);
        let counter = if sent { &self.sent } else { &self.refused };
        counter.fetch_add(1, Ordering::AcqRel);
        sent
    }

    /// Frames dropped with no device open, or a connection too full to take them.
    pub fn refused_frames(&self) -> u64 {
        self.refused.load(Ordering::Acquire)
    }

    /// What the device's side carried, and its own last report.
    pub fn counts(&self) -> DeviceCounts {
        self.devices.counts(self.id)
    }

    /// Frames the device took since its streams opened.
    pub fn sent_frames(&self) -> u64 {
        self.sent.load(Ordering::Acquire)
    }

    /// Frames the device reports played since its streams opened.
    pub fn played_frames(&self) -> u64 {
        self.played.load(Ordering::Acquire)
    }

    pub fn played(&self) -> PlayedFrames {
        PlayedFrames(Arc::clone(&self.played))
    }

    /// Whether a device has the streams open now.
    pub fn is_open(&self) -> bool {
        self.devices.is_open(self.id)
    }

    /// Whether the device reported its audio taken from it.
    pub fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Acquire)
    }

    /// Runs `hook` when the device reports its audio taken, at most once.
    pub fn on_interrupt(&self, hook: impl FnOnce() + Send + 'static) {
        self.devices.on_interrupt(self.id, Box::new(hook));
    }
}

impl Drop for DeviceAudio {
    fn drop(&mut self) {
        self.devices.close(self.id);
    }
}

/// Summaries a call's audio keeps, newest last, for a reader that polls them
/// (the iOS tunnel's memory log); each has its own sequence number.
#[derive(Default)]
pub struct CallAudioLog(Mutex<CallAudioEntries>);

#[derive(Default)]
struct CallAudioEntries {
    last: u64,
    entries: VecDeque<(u64, String)>,
}

const CALL_AUDIO_LOG_ENTRIES: usize = 16;

impl CallAudioLog {
    /// Keeps `summary` (JSON); the oldest goes past the bound.
    pub fn push(&self, summary: String) -> u64 {
        let mut log = self.0.lock().unwrap_or_else(|error| error.into_inner());
        log.last += 1;
        let seq = log.last;
        if log.entries.len() == CALL_AUDIO_LOG_ENTRIES {
            log.entries.pop_front();
        }
        log.entries.push_back((seq, summary));
        seq
    }

    /// The oldest summary after `seq`, with its own sequence number.
    pub fn after(&self, seq: u64) -> Option<(u64, String)> {
        let log = self.0.lock().unwrap_or_else(|error| error.into_inner());
        log.entries.iter().find(|(entry, _)| *entry > seq).cloned()
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use std::sync::Mutex;

    use super::*;

    /// A device that records what the host sent it.
    #[derive(Default)]
    pub(crate) struct FakeDevice {
        pub opened: Mutex<Vec<AudioOpen>>,
        pub closed: Mutex<Vec<AudioClose>>,
        pub frames: Mutex<Vec<(u32, Vec<u8>)>>,
        /// Refuses every frame, as a full connection does.
        pub refuse: AtomicBool,
    }

    impl FakeDevice {
        pub(crate) fn last_open(&self) -> AudioOpen {
            self.opened
                .lock()
                .unwrap()
                .last()
                .cloned()
                .expect("an open")
        }

        pub(crate) fn frames_on(&self, stream: u32) -> Vec<Vec<u8>> {
            self.frames
                .lock()
                .unwrap()
                .iter()
                .filter(|(on, _)| *on == stream)
                .map(|(_, frame)| frame.clone())
                .collect()
        }
    }

    impl DeviceLink for FakeDevice {
        fn open(&self, open: &AudioOpen) -> bool {
            self.opened.lock().unwrap().push(open.clone());
            true
        }

        fn close(&self, close: &AudioClose) {
            self.closed.lock().unwrap().push(close.clone());
        }

        fn send(&self, stream: u32, frame: Vec<u8>) -> bool {
            if self.refuse.load(Ordering::Acquire) {
                return false;
            }
            self.frames.lock().unwrap().push((stream, frame));
            true
        }
    }

    pub(crate) fn pcm(samples: &[i16]) -> Vec<u8> {
        samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::fake::{FakeDevice, pcm};
    use super::*;

    fn capture() -> (Capture, mpsc::Receiver<Vec<i16>>) {
        let (tx, rx) = mpsc::channel();
        (
            Box::new(move |samples: &[i16]| {
                let _ = tx.send(samples.to_vec());
            }),
            rx,
        )
    }

    #[test]
    fn a_voice_message_needs_a_device_and_records_only_its_own_stream() {
        let devices = AudioDevices::default();
        let (record, _) = capture();
        assert!(matches!(
            devices.open(AudioPurpose::MemoRecord, Some(record), false),
            Err(NoDevice)
        ));

        let device = Arc::new(FakeDevice::default());
        devices.attach(7, device.clone());
        let (record, recorded) = capture();
        let memo = devices
            .open(AudioPurpose::MemoRecord, Some(record), false)
            .unwrap();
        let open = device.last_open();
        assert_eq!(open.purpose, AudioPurpose::MemoRecord);
        assert_eq!(
            (open.sample_rate, open.channels, open.frame_ms),
            (48_000, 1, 20)
        );
        assert!(open.stream_out.is_none());
        let stream = open.stream_in.unwrap();

        devices.recorded(7, stream, &pcm(&[1, -2, 3]));
        devices.recorded(8, stream, &pcm(&[9]));
        devices.recorded(7, stream + 1, &pcm(&[9]));
        assert_eq!(recorded.try_recv().unwrap(), vec![1, -2, 3]);
        assert!(recorded.try_recv().is_err(), "another connection or stream");

        drop(memo);
        assert_eq!(
            device.closed.lock().unwrap().last().unwrap().reason,
            Some(AudioCloseReason::Ended)
        );
        devices.recorded(7, stream, &pcm(&[1]));
        assert!(recorded.try_recv().is_err(), "a closed stream");
    }

    #[test]
    fn a_call_waits_for_a_device_and_survives_losing_it() {
        let devices = AudioDevices::default();
        let (record, recorded) = capture();
        let call = devices
            .open(AudioPurpose::Call, Some(record), true)
            .unwrap();
        assert!(!call.is_open());
        assert!(!call.play(&[0; FRAME_SAMPLES]));
        assert_eq!(call.sent_frames(), 0, "nowhere to play");

        let first = Arc::new(FakeDevice::default());
        devices.attach(1, first.clone());
        assert!(call.is_open());
        let open = first.last_open();
        assert_eq!(open.purpose, AudioPurpose::Call);
        assert!(call.play(&[5; FRAME_SAMPLES + 10]));
        let out = first.frames_on(open.stream_out.unwrap());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), FRAME_BYTES);

        devices.detach(1, false);
        assert!(!call.is_open());
        assert!(
            first.closed.lock().unwrap().is_empty(),
            "its connection is gone"
        );
        devices.recorded(1, open.stream_in.unwrap(), &pcm(&[1]));
        assert!(recorded.try_recv().is_err());

        let second = Arc::new(FakeDevice::default());
        devices.attach(2, second.clone());
        let reopened = second.last_open();
        assert_ne!(reopened.stream_in, open.stream_in, "fresh stream ids");
        devices.recorded(2, reopened.stream_in.unwrap(), &pcm(&[4]));
        assert_eq!(
            recorded.try_recv().unwrap(),
            vec![4],
            "the same call records again"
        );
    }

    #[test]
    fn the_latest_attach_wins_and_a_voice_message_ends_with_its_device() {
        let devices = AudioDevices::default();
        let first = Arc::new(FakeDevice::default());
        devices.attach(1, first.clone());
        let memo = devices.open(AudioPurpose::MemoPlay, None, true).unwrap();
        let stream = first.last_open().stream_out.unwrap();
        devices.played(1, stream, 3);
        devices.played(1, stream, 2);
        assert_eq!(memo.played_frames(), 3, "counts never go back");
        devices.played(1, stream + 7, 9);
        assert_eq!(memo.played_frames(), 3);

        let second = Arc::new(FakeDevice::default());
        devices.attach(2, second.clone());
        assert_eq!(
            first.closed.lock().unwrap().last().unwrap().reason,
            Some(AudioCloseReason::Replaced)
        );
        assert!(!memo.is_open());
        assert!(
            second.opened.lock().unwrap().is_empty(),
            "a message does not move"
        );

        devices.detach(1, true);
        assert!(devices.is_attached(), "only the device itself detaches it");
        devices.detach(2, true);
        assert!(!devices.is_attached());
    }

    #[test]
    fn an_interruption_ends_a_voice_message_but_not_a_call() {
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(1, device.clone());
        let (record, recorded) = capture();
        let memo = devices
            .open(AudioPurpose::MemoRecord, Some(record), false)
            .unwrap();
        let (told, heard) = mpsc::channel();
        memo.on_interrupt(move || told.send(()).unwrap());
        let stream = device.last_open().stream_in.unwrap();
        devices.interrupted(2, stream);
        assert!(!memo.interrupted(), "only the device's own report counts");
        devices.interrupted(1, stream);
        devices.interrupted(1, stream);
        assert!(memo.interrupted());
        assert_eq!(heard.try_iter().count(), 1, "told once");
        devices.recorded(1, stream, &pcm(&[1]));
        assert!(recorded.try_recv().is_err(), "the recording takes no more");

        let (record, call_recorded) = capture();
        let call = devices
            .open(AudioPurpose::Call, Some(record), true)
            .unwrap();
        let call_in = device.last_open().stream_in.unwrap();
        devices.interrupted(1, call_in);
        assert!(!call.interrupted());
        devices.recorded(1, call_in, &pcm(&[2]));
        assert_eq!(call_recorded.try_recv().unwrap(), vec![2]);
    }

    #[test]
    fn call_audio_summaries_keep_the_newest_in_order() {
        let log = CallAudioLog::default();
        assert_eq!(log.after(0), None);
        let seqs: Vec<u64> = (0..20).map(|n| log.push(n.to_string())).collect();
        let (first, oldest) = log.after(0).unwrap();
        assert_eq!(oldest, "4", "the oldest past the bound went");
        assert_eq!(first, seqs[4]);
        assert_eq!(log.after(seqs[18]), Some((seqs[19], "19".to_owned())));
        assert_eq!(log.after(seqs[19]), None);
    }

    #[test]
    fn finishing_pads_the_last_frame_with_silence() {
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(1, device.clone());
        let memo = devices.open(AudioPurpose::MemoPlay, None, true).unwrap();
        assert!(memo.play(&[3; 100]), "nothing to send yet");
        assert_eq!(memo.sent_frames(), 0);
        memo.finish();
        let frames = device.frames_on(device.last_open().stream_out.unwrap());
        assert_eq!(memo.sent_frames(), 1);
        assert_eq!(frames[0].len(), FRAME_BYTES);
        assert_eq!(&frames[0][..2], &3i16.to_le_bytes());
        assert_eq!(&frames[0][200..202], &[0, 0]);
    }
}
