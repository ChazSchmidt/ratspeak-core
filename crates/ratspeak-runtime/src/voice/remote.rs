//! Calls and voice messages through the attached audio device, for a host
//! with no microphone or speaker of its own. Recording goes through the same
//! input processing and framing as a local microphone, playback through the
//! same resampling and `PlaybackLevel` as a local speaker.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use lxst_core::{Profile, RawAudioFrame};
use lxst_telephony::TelephonyControl;
use ratspeak_api::voice::AudioPurpose;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::call_stats::{CallCounters, DeviceSide};
use super::playback::PlaybackLevel;
use super::{
    AUDIO_FRAME_CHANNEL_DEPTH, AUDIO_SPEAKER_CHANNEL_DEPTH, InputFrameBuilder, VoiceResult,
    apply_fade_in, fade_sample_count, ptt, push_input_samples, resample_output_frame,
};
use crate::audio_device::{
    AudioDevices, Capture, DeviceAudio, FRAME_MS, FRAME_SAMPLES, PlayedFrames, SAMPLE_RATE,
};

/// What a local microphone reports when there is none.
const NO_MICROPHONE: &str = "No microphone is available";
const MICROPHONE_DID_NOT_START: &str = "The microphone did not start";
/// Android's voice microphone took up to 0.7 s on a Pixel; a Bluetooth headset takes longer.
const MICROPHONE_START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const NO_SPEAKER: &str = "No speaker is available";
/// How far playback runs ahead of what the device reports played.
const PLAYBACK_LEAD_FRAMES: u64 =
    (crate::voice_memo::NATIVE_PLAYBACK_REFILL_TARGET_MS / FRAME_MS) as u64;

/// Device frames, normalized into `profile`'s frames of `target_frames`;
/// `counters` hears what each push became.
fn capture_into(
    profile: Profile,
    target_frames: usize,
    counters: Option<Arc<CallCounters>>,
) -> (Capture, mpsc::Receiver<RawAudioFrame>) {
    let (capture_tx, capture_rx) = mpsc::channel(AUDIO_FRAME_CHANNEL_DEPTH);
    let builder = Arc::new(Mutex::new(InputFrameBuilder::new(
        1,
        SAMPLE_RATE,
        usize::from(profile.channels()),
        profile.sample_rate_hz(),
        target_frames,
    )));
    let capture = Box::new(move |samples: &[i16]| {
        let samples: Vec<f32> = samples
            .iter()
            .map(|sample| f32::from(*sample) / f32::from(i16::MAX))
            .collect();
        let pushed = push_input_samples(&samples, &builder, &capture_tx);
        if let Some(counters) = &counters {
            let muted = if pushed.muted {
                samples.len() / FRAME_SAMPLES
            } else {
                0
            };
            counters.pushed(pushed.frames, pushed.full, muted);
        }
    });
    (capture, capture_rx)
}

fn to_pcm(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16)
        .collect()
}

/// A call's streams on the device, or the call waiting for one; it records
/// and plays again whenever a device attaches.
pub(super) struct CallAudio {
    device: Arc<DeviceAudio>,
    sink_task: JoinHandle<()>,
}

impl CallAudio {
    pub(super) async fn start(
        devices: &AudioDevices,
        link_id: [u8; 16],
        profile: Profile,
        control_tx: mpsc::Sender<TelephonyControl>,
        counters: Arc<CallCounters>,
    ) -> VoiceResult<Self> {
        let (capture, capture_rx) =
            capture_into(profile, profile.sample_frames_per_packet(), Some(counters));
        let device = Arc::new(
            devices
                .open(AudioPurpose::Call, Some(capture), true)
                .map_err(|_| NO_MICROPHONE.to_string())?,
        );
        let (speaker_tx, mut speaker_rx) =
            mpsc::channel::<RawAudioFrame>(AUDIO_SPEAKER_CHANNEL_DEPTH);
        let source_rate = profile.sample_rate_hz();
        // Weak, so hanging up closes the streams at once, not when the task ends.
        let output = Arc::downgrade(&device);
        let sink_task = ratspeak_common::session::spawn(async move {
            let mut fade_remaining = fade_sample_count(SAMPLE_RATE, 1);
            let fade_total = fade_remaining;
            let mut level = PlaybackLevel::new(SAMPLE_RATE, 1);
            while let Some(frame) = speaker_rx.recv().await {
                let Some(output) = output.upgrade() else {
                    return;
                };
                let mut samples = resample_output_frame(&frame, source_rate, SAMPLE_RATE, 1);
                apply_fade_in(&mut samples, &mut fade_remaining, fade_total);
                level.process(&mut samples);
                output.play(&to_pcm(&samples));
            }
        });
        let started = async {
            control_tx
                .send(TelephonyControl::StartAudioStream {
                    link_id,
                    gate: ptt::gate(link_id),
                    profile,
                    frames: capture_rx,
                })
                .await
                .map_err(|error| format!("Failed to start LXST microphone stream: {error}"))?;
            control_tx
                .send(TelephonyControl::StartAudioReceiveStream { frames: speaker_tx })
                .await
                .map_err(|error| format!("Failed to start LXST speaker stream: {error}"))
        };
        if let Err(error) = started.await {
            sink_task.abort();
            return Err(error);
        }
        Ok(Self { device, sink_task })
    }

    /// What the host sent the device and took from it so far.
    pub(super) fn side(&self) -> DeviceSide {
        DeviceSide {
            to_device: self.device.sent_frames(),
            refused: self.device.refused_frames(),
            counts: self.device.counts(),
        }
    }
}

impl Drop for CallAudio {
    fn drop(&mut self) {
        self.sink_task.abort();
    }
}

/// Keeps a voice message's recording stream open on the device.
pub(crate) struct DeviceCapture {
    _device: DeviceAudio,
}

/// Records a voice message from the device into `profile`'s frames; the
/// receiver ends when the recording stops, the device goes, or the system
/// takes its audio, which also runs `on_interrupt`.
///
/// Blocks until the device's microphone delivers its first frame, as a
/// local one returns only once open: answering on the open alone shows the
/// recorder, and its Stop where Record was, before a tap has lifted.
pub(super) fn start_capture(
    devices: &AudioDevices,
    profile: Profile,
    target_frames: usize,
    on_interrupt: impl FnOnce() + Send + 'static,
) -> VoiceResult<(DeviceCapture, mpsc::Receiver<RawAudioFrame>)> {
    let (mut capture, capture_rx) = capture_into(profile, target_frames, None);
    let (live_tx, live_rx) = std::sync::mpsc::sync_channel(1);
    let mut first = Some(live_tx);
    let capture: Capture = Box::new(move |samples: &[i16]| {
        if let Some(live) = first.take() {
            let _ = live.try_send(());
        }
        capture(samples);
    });
    let device = devices
        .open(AudioPurpose::MemoRecord, Some(capture), false)
        .map_err(|_| NO_MICROPHONE.to_string())?;
    device.on_interrupt(on_interrupt);
    // Disconnected: the device went or lost its audio before recording.
    match live_rx.recv_timeout(MICROPHONE_START_TIMEOUT) {
        Ok(()) => Ok((DeviceCapture { _device: device }, capture_rx)),
        Err(_) => Err(MICROPHONE_DID_NOT_START.to_string()),
    }
}

/// A voice message playing on the device, paced by what it reports played.
pub(crate) struct MemoOutput {
    device: DeviceAudio,
    progress: MemoProgress,
    source_sample_rate: u32,
    input_complete: AtomicBool,
    level: Mutex<PlaybackLevel>,
}

#[derive(Clone)]
struct MemoProgress {
    played: PlayedFrames,
    start_position_ms: u32,
    duration_ms: u32,
}

impl MemoProgress {
    fn position_ms(&self) -> u32 {
        let played_ms = self.played.get().saturating_mul(u64::from(FRAME_MS));
        self.start_position_ms
            .saturating_add(u32::try_from(played_ms).unwrap_or(u32::MAX))
            .min(self.duration_ms)
    }
}

#[derive(Clone)]
pub(crate) struct MemoOutputMonitor {
    progress: MemoProgress,
}

impl MemoOutputMonitor {
    pub(crate) fn position_ms(&self) -> u32 {
        self.progress.position_ms()
    }
}

impl MemoOutput {
    pub(super) fn start(
        devices: &AudioDevices,
        source_sample_rate: u32,
        start_position_ms: u32,
        duration_ms: u32,
    ) -> VoiceResult<Self> {
        let device = devices
            .open(AudioPurpose::MemoPlay, None, true)
            .map_err(|_| NO_SPEAKER.to_string())?;
        Ok(Self {
            progress: MemoProgress {
                played: device.played(),
                start_position_ms: start_position_ms.min(duration_ms),
                duration_ms,
            },
            device,
            source_sample_rate,
            input_complete: AtomicBool::new(false),
            level: Mutex::new(PlaybackLevel::new(SAMPLE_RATE, 1)),
        })
    }

    pub(crate) fn position_ms(&self) -> u32 {
        self.progress.position_ms()
    }

    /// Every frame sent has played, or the system took the device's audio.
    pub(crate) fn finished(&self) -> bool {
        self.device.interrupted()
            || (self.input_complete.load(Ordering::Acquire)
                && self.device.played_frames() >= self.device.sent_frames())
    }

    pub(crate) fn monitor(&self) -> MemoOutputMonitor {
        MemoOutputMonitor {
            progress: self.progress.clone(),
        }
    }

    pub(crate) fn needs_refill(&self) -> bool {
        !self.device.interrupted()
            && self
                .device
                .sent_frames()
                .saturating_sub(self.device.played_frames())
                < PLAYBACK_LEAD_FRAMES
    }

    pub(crate) fn enqueue_frame(&self, frame: &RawAudioFrame, skip_ms: u32) -> VoiceResult<()> {
        let mut samples = resample_output_frame(frame, self.source_sample_rate, SAMPLE_RATE, 1);
        self.level
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .process(&mut samples);
        let skip = (u64::from(skip_ms) * u64::from(SAMPLE_RATE) / 1_000).min(samples.len() as u64)
            as usize;
        samples.drain(..skip);
        if self.device.play(&to_pcm(&samples)) {
            Ok(())
        } else {
            Err("The audio device stopped taking the voice message".to_string())
        }
    }

    pub(crate) fn finish_input(&self) -> VoiceResult<()> {
        let tail = self
            .level
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .flush();
        self.device.play(&to_pcm(&tail));
        self.device.finish();
        self.input_complete.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn play(&self) -> VoiceResult<()> {
        if self.device.sent_frames() == 0 {
            return Err("Voice message decoded to empty PCM".to_string());
        }
        Ok(())
    }

    pub(crate) fn healthy(&self) -> bool {
        self.device.is_open()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ratspeak_api::voice::AudioDeviceStats;

    use super::super::InputFrameBuilder;
    use super::super::test_signals::{self as signals, Level};
    use super::*;
    use crate::audio_device::FRAME_BYTES;
    use crate::audio_device::fake::{FakeDevice, pcm};

    fn sine(frames: usize) -> Vec<i16> {
        (0..frames * FRAME_SAMPLES)
            .map(|index| {
                let phase = index as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32;
                (phase.sin() * 0.3 * f32::from(i16::MAX)) as i16
            })
            .collect()
    }

    fn record(devices: &AudioDevices, connection: u64, stream: u32, samples: &[i16]) {
        for frame in samples.chunks(FRAME_SAMPLES) {
            devices.recorded(connection, stream, &pcm(frame));
        }
    }

    async fn started_call(
        devices: &AudioDevices,
        profile: Profile,
    ) -> (
        CallAudio,
        mpsc::Receiver<RawAudioFrame>,
        mpsc::Sender<RawAudioFrame>,
    ) {
        let (call, encoder_input, decoded, _) =
            started_call_counting(devices, profile, Arc::default()).await;
        (call, encoder_input, decoded)
    }

    async fn started_call_counting(
        devices: &AudioDevices,
        profile: Profile,
        counters: Arc<CallCounters>,
    ) -> (
        CallAudio,
        mpsc::Receiver<RawAudioFrame>,
        mpsc::Sender<RawAudioFrame>,
        Arc<CallCounters>,
    ) {
        let (control_tx, mut control_rx) = mpsc::channel(4);
        let call = CallAudio::start(devices, [7; 16], profile, control_tx, Arc::clone(&counters))
            .await
            .unwrap();
        let Some(TelephonyControl::StartAudioStream {
            frames: encoder_input,
            profile: started,
            ..
        }) = control_rx.recv().await
        else {
            panic!("the microphone stream did not start");
        };
        assert_eq!(started, profile);
        let Some(TelephonyControl::StartAudioReceiveStream { frames: decoded }) =
            control_rx.recv().await
        else {
            panic!("the speaker stream did not start");
        };
        (call, encoder_input, decoded, counters)
    }

    async fn next_frame(frames: &mut mpsc::Receiver<RawAudioFrame>) -> RawAudioFrame {
        tokio::time::timeout(Duration::from_secs(5), frames.recv())
            .await
            .expect("a frame in time")
            .expect("the stream is open")
    }

    #[tokio::test]
    async fn a_call_encodes_the_devices_frames_and_plays_its_decoded_audio_there() {
        let _mute = super::super::MUTE_TESTS.lock().await;
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(1, device.clone());
        let profile = Profile::QualityMedium;
        let (_call, mut encoder_input, decoded) = started_call(&devices, profile).await;
        let open = device.last_open();
        assert_eq!(open.purpose, AudioPurpose::Call);

        record(&devices, 1, open.stream_in.unwrap(), &sine(10));
        let frame = next_frame(&mut encoder_input).await;
        assert_eq!(frame.samples.len(), profile.sample_frames_per_packet());
        assert!(
            frame.samples.iter().any(|sample| sample.abs() > 0.01),
            "the encoder hears the device"
        );

        let samples = vec![0.25; profile.sample_frames_per_packet()];
        decoded
            .send(RawAudioFrame::new(1, samples).unwrap())
            .await
            .unwrap();
        let out = open.stream_out.unwrap();
        let expected = profile.sample_frames_per_packet() * SAMPLE_RATE as usize
            / profile.sample_rate_hz() as usize
            / FRAME_SAMPLES;
        tokio::time::timeout(Duration::from_secs(5), async {
            while device.frames_on(out).len() < expected {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("decoded audio reached the device");
        let frames = device.frames_on(out);
        assert!(frames.iter().all(|frame| frame.len() == FRAME_BYTES));
        let last = frames.last().unwrap();
        assert!(
            i16::from_le_bytes([last[0], last[1]]) > 0,
            "leveled, not silent"
        );
    }

    #[tokio::test]
    async fn a_call_keeps_going_muted_when_its_device_drops_and_comes_back_on_the_next() {
        let _mute = super::super::MUTE_TESTS.lock().await;
        let devices = AudioDevices::default();
        let (call, mut encoder_input, decoded) =
            started_call(&devices, Profile::QualityMedium).await;
        // Answered before any device attached: the call waits for one.
        let first = Arc::new(FakeDevice::default());
        devices.attach(1, first.clone());
        let stream = first.last_open().stream_in.unwrap();
        record(&devices, 1, stream, &sine(10));
        next_frame(&mut encoder_input).await;

        devices.detach(1, false);
        while encoder_input.try_recv().is_ok() {}
        record(&devices, 1, stream, &sine(10));
        decoded
            .send(RawAudioFrame::new(1, vec![0.25; 1440]).unwrap())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(encoder_input.try_recv().is_err(), "muted without a device");
        assert!(!encoder_input.is_closed(), "the call's stream stays up");

        let second = Arc::new(FakeDevice::default());
        devices.attach(2, second.clone());
        let reopened = second.last_open();
        assert_eq!(reopened.purpose, AudioPurpose::Call);
        record(&devices, 2, reopened.stream_in.unwrap(), &sine(10));
        next_frame(&mut encoder_input).await;
        drop(call);
        assert_eq!(
            second.closed.lock().unwrap().len(),
            1,
            "hanging up closes it"
        );
    }

    /// Mute sends silence at the microphone's pace, as Python's mixer at gain 0,
    /// so the peer hears a live call; released push-to-talk sends nothing.
    #[tokio::test]
    async fn a_muted_call_sends_silence_and_released_push_to_talk_sends_nothing() {
        let _mute = super::super::MUTE_TESTS.lock().await;
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(1, device.clone());
        let profile = Profile::QualityMedium;
        let (_call, mut encoder_input, _decoded, counters) =
            started_call_counting(&devices, profile, Arc::default()).await;
        let stream = device.last_open().stream_in.unwrap();
        let per_push = (10 * FRAME_SAMPLES * profile.sample_rate_hz() as usize
            / SAMPLE_RATE as usize)
            / profile.sample_frames_per_packet();
        let drain = |frames: &mut mpsc::Receiver<RawAudioFrame>| {
            std::iter::from_fn(|| frames.try_recv().ok()).collect::<Vec<_>>()
        };

        super::super::VOICE_MICROPHONE_MUTED.store(true, Ordering::Relaxed);
        record(&devices, 1, stream, &sine(10));
        let muted = drain(&mut encoder_input);
        super::super::VOICE_MICROPHONE_MUTED.store(false, Ordering::Relaxed);
        assert_eq!(muted.len(), per_push, "every frame still goes out");
        assert!(
            muted
                .iter()
                .all(|frame| frame.samples.iter().all(|s| *s == 0.0)),
            "at gain 0"
        );
        assert_eq!(counters.to_encoder_frames(), per_push as u64);

        record(&devices, 1, stream, &sine(10));
        let unmuted = drain(&mut encoder_input);
        assert!(
            unmuted
                .iter()
                .any(|frame| frame.samples.iter().any(|s| s.abs() > 0.01)),
            "unmuted, the encoder hears the device again"
        );

        assert!(ptt::sync([7; 16], Profile::BandwidthUltraLow).is_none());
        record(&devices, 1, stream, &sine(10));
        let held = drain(&mut encoder_input);
        ptt::clear();
        assert!(held.is_empty(), "push-to-talk released sends nothing");
    }

    async fn wait_until(mut done: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !done() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("in time");
    }

    #[tokio::test]
    async fn a_call_counts_each_hop_through_its_device() {
        let _mute = super::super::MUTE_TESTS.lock().await;
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(1, device.clone());
        let profile = Profile::QualityMedium;
        let (call, mut encoder_input, decoded, counters) =
            started_call_counting(&devices, profile, Arc::default()).await;
        let open = device.last_open();
        let (stream_in, stream_out) = (open.stream_in.unwrap(), open.stream_out.unwrap());

        record(&devices, 1, stream_in, &sine(9));
        next_frame(&mut encoder_input).await;
        record(&devices, 2, stream_in, &sine(3));
        let side = call.side();
        assert_eq!(
            side.counts.recorded_frames, 9,
            "only its own device's frames"
        );
        assert_eq!(side.counts.opens, 1);
        let encoded = (9 * FRAME_SAMPLES * profile.sample_rate_hz() as usize
            / SAMPLE_RATE as usize)
            / profile.sample_frames_per_packet();
        assert_eq!(
            counters.to_encoder_frames(),
            encoded as u64,
            "every whole codec frame reached the encoder"
        );

        let per_frame = profile.sample_frames_per_packet() * SAMPLE_RATE as usize
            / profile.sample_rate_hz() as usize
            / FRAME_SAMPLES;
        decoded
            .send(RawAudioFrame::new(1, vec![0.25; profile.sample_frames_per_packet()]).unwrap())
            .await
            .unwrap();
        wait_until(|| call.side().to_device == per_frame as u64).await;
        device.refuse.store(true, Ordering::Release);
        decoded
            .send(RawAudioFrame::new(1, vec![0.25; profile.sample_frames_per_packet()]).unwrap())
            .await
            .unwrap();
        wait_until(|| call.side().refused == per_frame as u64).await;
        assert_eq!(call.side().to_device, per_frame as u64, "refused, not sent");

        let report = AudioDeviceStats {
            stream_in: Some(stream_in),
            stream_out: Some(stream_out),
            received: 3,
            played: 2,
            underruns: 1,
            ..AudioDeviceStats::default()
        };
        devices.device_stats(2, report);
        assert_eq!(
            call.side().counts.device,
            None,
            "another connection's report"
        );
        devices.device_stats(1, report);
        assert_eq!(call.side().counts.device, Some(report));

        devices.detach(1, false);
        let second = Arc::new(FakeDevice::default());
        devices.attach(3, second.clone());
        let side = call.side();
        assert_eq!(side.counts.opens, 2, "opened again on the next device");
        assert_eq!(
            side.counts.device, None,
            "the old device's report went with it"
        );
    }

    type Started = VoiceResult<(DeviceCapture, mpsc::Receiver<RawAudioFrame>)>;

    fn start_aside(
        devices: &AudioDevices,
        on_interrupt: impl FnOnce() + Send + 'static,
    ) -> std::thread::JoinHandle<Started> {
        let devices = devices.clone();
        let frames = Profile::QualityMedium.sample_frames_per_packet();
        std::thread::spawn(move || {
            start_capture(&devices, Profile::QualityMedium, frames, on_interrupt)
        })
    }

    fn opened_stream(device: &FakeDevice) -> u32 {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(open) = device.opened.lock().unwrap().last() {
                return open.stream_in.unwrap();
            }
            assert!(std::time::Instant::now() < deadline, "no audio_open");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[tokio::test]
    async fn a_voice_message_records_from_the_device_and_ends_with_it() {
        let devices = AudioDevices::default();
        assert_eq!(
            start_capture(&devices, Profile::QualityMedium, 1440, || {}).err(),
            Some(NO_MICROPHONE.to_string()),
            "no device, no microphone"
        );
        let device = Arc::new(FakeDevice::default());
        devices.attach(3, device.clone());
        let frames_per_packet = Profile::QualityMedium.sample_frames_per_packet();
        let starting = start_aside(&devices, || {});
        let stream = opened_stream(&device);
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            !starting.is_finished(),
            "no answer before the microphone records"
        );
        record(&devices, 3, stream, &sine(10));
        let (_capture, mut frames) = starting.join().unwrap().unwrap();
        assert_eq!(
            next_frame(&mut frames).await.samples.len(),
            frames_per_packet
        );
        devices.detach(3, false);
        while frames.try_recv().is_ok() {}
        assert!(
            frames.recv().await.is_none(),
            "the recording ends with its device"
        );
    }

    #[tokio::test]
    async fn an_interrupted_recording_ends_and_says_so() {
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(5, device.clone());
        let (told, mut heard) = mpsc::unbounded_channel();
        let starting = start_aside(&devices, move || {
            let _ = told.send(());
        });
        let stream = opened_stream(&device);
        record(&devices, 5, stream, &sine(1));
        let (_capture, mut frames) = starting.join().unwrap().unwrap();
        devices.interrupted(5, stream);
        assert_eq!(heard.recv().await, Some(()));
        assert!(frames.recv().await.is_none(), "the recording takes no more");
    }

    #[test]
    fn a_recording_does_not_start_when_its_device_never_records() {
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(8, device.clone());
        let starting = start_aside(&devices, || {});
        devices.interrupted(8, opened_stream(&device));
        assert_eq!(
            starting.join().unwrap().err(),
            Some(MICROPHONE_DID_NOT_START.to_string()),
            "audio taken before the first frame"
        );

        let device = Arc::new(FakeDevice::default());
        devices.attach(9, device.clone());
        let starting = start_aside(&devices, || {});
        opened_stream(&device);
        devices.detach(9, false);
        assert_eq!(
            starting.join().unwrap().err(),
            Some(MICROPHONE_DID_NOT_START.to_string()),
            "the device went before the first frame"
        );
    }

    #[test]
    fn an_interrupted_playback_ends_as_if_finished() {
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(6, device.clone());
        let output = MemoOutput::start(&devices, 48_000, 0, 10_000).unwrap();
        let frame = RawAudioFrame::new(1, vec![0.1; 960]).unwrap();
        output.enqueue_frame(&frame, 0).unwrap();
        assert!(!output.finished());
        devices.interrupted(6, device.last_open().stream_out.unwrap());
        assert!(output.finished());
        assert!(!output.needs_refill(), "nothing more is decoded");
        assert!(output.healthy(), "an end, not an error");
    }

    #[test]
    fn voice_message_playback_follows_what_the_device_played() {
        let devices = AudioDevices::default();
        assert!(MemoOutput::start(&devices, 48_000, 0, 10_000).is_err());
        let device = Arc::new(FakeDevice::default());
        devices.attach(4, device.clone());
        let output = MemoOutput::start(&devices, 48_000, 1_000, 10_000).unwrap();
        let stream = device.last_open().stream_out.unwrap();
        assert!(output.play().is_err(), "nothing decoded yet");
        let frame = RawAudioFrame::new(1, vec![0.1; 960]).unwrap();
        let mut queued = 0;
        while output.needs_refill() {
            output.enqueue_frame(&frame, 0).unwrap();
            queued += 1;
            assert!(queued < 1_000, "the lead is bounded");
        }
        assert_eq!(output.device.sent_frames(), PLAYBACK_LEAD_FRAMES);
        output.play().unwrap();
        assert_eq!(output.position_ms(), 1_000, "nothing played yet");

        devices.played(4, stream, 10);
        assert_eq!(output.position_ms(), 1_200);
        assert_eq!(output.monitor().position_ms(), 1_200);
        assert!(output.needs_refill());
        output.finish_input().unwrap();
        assert!(!output.finished(), "frames still to play");
        devices.played(4, stream, output.device.sent_frames());
        assert!(output.finished());

        devices.detach(4, false);
        assert!(!output.healthy(), "its device went");
        assert!(output.enqueue_frame(&frame, 0).is_err());
    }

    /// What a far phone sends for `mic`: the device path's input processing at `profile`.
    fn sent(mic: &[f32], profile: Profile) -> Vec<RawAudioFrame> {
        let mut builder = InputFrameBuilder::new(
            1,
            SAMPLE_RATE,
            1,
            profile.sample_rate_hz(),
            profile.sample_frames_per_packet(),
        );
        builder.push_interleaved(mic)
    }

    /// Unprocessed `samples` in `profile`'s frames, as an upstream LXST sender's AGC leaves them.
    fn framed(samples: &[f32], profile: Profile) -> Vec<RawAudioFrame> {
        samples
            .chunks_exact(profile.sample_frames_per_packet())
            .map(|chunk| RawAudioFrame::new(1, chunk.to_vec()).unwrap())
            .collect()
    }

    /// Through the network: LXST's Opus encoder and the receive side's decoder.
    fn over_opus(frames: &[RawAudioFrame], profile: Profile) -> Vec<RawAudioFrame> {
        let mut encoder = lxst_core::OpusEncoderState::new(profile).unwrap();
        let mut decoder =
            lxst_core::OpusPacketDecoder::new(profile.sample_rate_hz(), profile.channels())
                .unwrap();
        frames
            .iter()
            .map(|frame| {
                let packet = encoder.encode_frame(frame).unwrap();
                decoder.decode_packet(&packet.payload).unwrap()
            })
            .collect()
    }

    /// What the window's player gets for `decoded`, through a call's sink and its device.
    async fn played(decoded: &[RawAudioFrame], profile: Profile) -> Vec<f32> {
        let devices = AudioDevices::default();
        let device = Arc::new(FakeDevice::default());
        devices.attach(1, device.clone());
        let (_call, _encoder_input, sink) = started_call(&devices, profile).await;
        let out = device.last_open().stream_out.unwrap();
        let samples: usize = decoded.iter().map(|frame| frame.samples.len()).sum();
        let expected = samples * SAMPLE_RATE as usize / profile.sample_rate_hz() as usize;
        for frame in decoded {
            sink.send(frame.clone()).await.unwrap();
        }
        wait_until(|| device.frames_on(out).len() == expected / FRAME_SAMPLES).await;
        device
            .frames_on(out)
            .iter()
            .flat_map(|frame| signals::from_device_frame(frame))
            .collect()
    }

    fn joined(frames: &[RawAudioFrame]) -> Vec<f32> {
        frames
            .iter()
            .flat_map(|frame| frame.samples.clone())
            .collect()
    }

    struct Stages {
        mic: Level,
        sent: Level,
        decoded: Level,
        device: Level,
        /// The device's second half, once the level has settled.
        settled: Level,
    }

    async fn stages(mic: &[f32], ratspeak_sender: bool) -> Stages {
        let profile = Profile::QualityHigh;
        let sent = if ratspeak_sender {
            // As the device records it: i16, read back as `capture_into` does.
            let recorded: Vec<f32> = signals::to_pcm(mic)
                .iter()
                .map(|sample| f32::from(*sample) / f32::from(i16::MAX))
                .collect();
            sent(&recorded, profile)
        } else {
            framed(mic, profile)
        };
        let decoded = over_opus(&sent, profile);
        let device = played(&decoded, profile).await;
        Stages {
            mic: signals::level(mic),
            sent: signals::level(&joined(&sent)),
            decoded: signals::level(&joined(&decoded)),
            device: signals::level(&device),
            settled: signals::level(&device[device.len() / 2..]),
        }
    }

    /// Decode → `CallAudio` → the device, for each kind of sender. `RATSPEAK_SPEECH_WAV` adds
    /// recordings (16-bit mono 48 kHz WAV, `:`-separated); `RATSPEAK_LEVEL_REPORT` names a file
    /// for the levels.
    #[tokio::test]
    async fn the_receive_path_levels_stage_by_stage() {
        let _mute = super::super::MUTE_TESTS.lock().await;
        let target = super::super::playback::TARGET_DBFS;
        let ceiling = signals::db(super::super::playback::CEILING);
        let mut report = String::new();
        for (name, mic_dbfs, ratspeak_sender) in [
            ("Ratspeak sender, quiet mic", -38.0, true),
            ("Ratspeak sender, typical mic", -26.0, true),
            ("Ratspeak sender, loud mic", -14.0, true),
            (
                "upstream LXST sender (its AGC leaves -30 dBFS)",
                -30.0,
                false,
            ),
        ] {
            let mut inputs = vec![("synthetic".to_string(), signals::speech(8.0, mic_dbfs, 7))];
            for path in std::env::var("RATSPEAK_SPEECH_WAV")
                .unwrap_or_default()
                .split(':')
            {
                if !path.is_empty() {
                    let path = std::path::Path::new(path);
                    inputs.push((
                        path.display().to_string(),
                        signals::recording(path, mic_dbfs),
                    ));
                }
            }
            for (input, speech) in inputs {
                let stages = stages(&speech, ratspeak_sender).await;
                report.push_str(&format!(
                    "{name}, {input}\n  mic     {}\n  sent    {}\n  decoded {}\n  device  {}\n  settled {}\n",
                    stages.mic, stages.sent, stages.decoded, stages.device, stages.settled
                ));
                assert!(
                    (stages.decoded.active_dbfs - stages.sent.active_dbfs).abs() < 1.0,
                    "{name}: the codec keeps the level"
                );
                assert!(
                    stages.device.peak_dbfs <= ceiling + 0.01,
                    "{name}: never past −1 dBFS"
                );
                let reachable =
                    (stages.decoded.active_dbfs + super::super::playback::MAX_GAIN_DB).min(target);
                assert!(
                    (stages.settled.active_dbfs - reachable).abs() < 2.0,
                    "{name}: {} where {reachable} was reachable",
                    stages.settled
                );
            }
        }
        for amplitude_dbfs in [-30.0, -20.0, -12.0, -6.0, -3.0] {
            let tone = signals::sine(2.0, 1_000.0, signals::linear(amplitude_dbfs));
            let device = played(&framed(&tone, Profile::QualityHigh), Profile::QualityHigh).await;
            let steady = &device[device.len() / 2..];
            let thd = signals::thd_percent(steady, 1_000.0);
            report.push_str(&format!(
                "1 kHz at {amplitude_dbfs} dBFS peak -> device {}  thd {thd:.3} %\n",
                signals::level(steady)
            ));
            assert!(thd < 0.1, "the host's stage shapes no waveform: {thd} %");
        }
        if let Ok(path) = std::env::var("RATSPEAK_LEVEL_REPORT") {
            std::fs::write(path, report).unwrap();
        }
    }
}
