//! One call's audio, hop by hop. While it runs the host logs a summary every
//! few seconds and once when it stops, and keeps each for the iOS tunnel's
//! telemetry (`AppState::call_audio`). Network counts are LXST's codec
//! frames; host and device counts are the device's 20 ms frames.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use lxst_core::Profile;
use lxst_telephony::TelephonyServiceEvent;
use ratspeak_api::voice::AudioDeviceStats;
use serde::Serialize;

use super::profile_key;
use crate::audio_device::{CallAudioLog, DeviceCounts};

pub(super) const SUMMARY_EVERY: Duration = Duration::from_secs(5);

/// What the host's own steps counted for one call's audio.
#[derive(Debug, Default)]
pub(super) struct CallCounters {
    received: AtomicU64,
    decoded: AtomicU64,
    decode_dropped: AtomicU64,
    encoded: AtomicU64,
    packets: AtomicU64,
    to_encoder: AtomicU64,
    encoder_full: AtomicU64,
    muted: AtomicU64,
}

impl CallCounters {
    /// Microphone audio pushed toward the encoder: codec frames it took and
    /// those its queue had no room for, and `muted_frames` recorded while muted
    /// (sent as silence) or held by push-to-talk (dropped).
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    pub(super) fn pushed(&self, frames: usize, full: usize, muted_frames: usize) {
        add(&self.to_encoder, frames);
        add(&self.encoder_full, full);
        add(&self.muted, muted_frames);
    }

    #[cfg(test)]
    pub(super) fn to_encoder_frames(&self) -> u64 {
        get(&self.to_encoder)
    }
}

fn add(counter: &AtomicU64, count: usize) {
    if count > 0 {
        counter.fetch_add(count as u64, Ordering::Relaxed);
    }
}

fn get(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}

/// What the host sent the device and took from it (a remote device only).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DeviceSide {
    pub(super) to_device: u64,
    pub(super) refused: u64,
    pub(super) counts: DeviceCounts,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct CallAudioSummary {
    link: String,
    profile: &'static str,
    frame_ms: u16,
    seconds: f64,
    ended: bool,
    net: NetCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<HostCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    device: Option<AudioDeviceStats>,
}

/// LXST's codec frames: from the network, decoded for the speaker (and those
/// the speaker's queue dropped), and sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct NetCounts {
    received: u64,
    decoded: u64,
    decode_dropped: u64,
    encoded: u64,
    packets: u64,
}

/// The host's side of a remote device: 20 ms frames sent to it and refused by
/// its connection, recorded from it, codec frames handed to the encoder (and
/// dropped with its queue full), 20 ms frames recorded muted or held by
/// push-to-talk, and how
/// often the call's streams opened on a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct HostCounts {
    to_device: u64,
    refused: u64,
    from_device: u64,
    to_encoder: u64,
    encoder_full: u64,
    muted: u64,
    opens: u64,
}

pub(super) struct CallTelemetry {
    link_id: [u8; 16],
    profile: Profile,
    started: Instant,
    last: Instant,
    pub(super) counters: Arc<CallCounters>,
    log: Arc<CallAudioLog>,
}

impl CallTelemetry {
    pub(super) fn new(link_id: [u8; 16], profile: Profile, log: Arc<CallAudioLog>) -> Self {
        let now = Instant::now();
        Self {
            link_id,
            profile,
            started: now,
            last: now,
            counters: Arc::default(),
            log,
        }
    }

    /// Counts an LXST media event of this call; false for anything else.
    pub(super) fn record(&self, event: &TelephonyServiceEvent) -> bool {
        let counters = &self.counters;
        match event {
            TelephonyServiceEvent::MediaReceived { link_id, frames }
                if *link_id == self.link_id =>
            {
                add(&counters.received, *frames);
            }
            TelephonyServiceEvent::MediaSent {
                link_id,
                frames,
                packets,
            } if *link_id == self.link_id => {
                add(&counters.encoded, *frames);
                add(&counters.packets, *packets);
            }
            TelephonyServiceEvent::OpusReceiveStreamFrames {
                link_id,
                frames,
                dropped,
                ..
            }
            | TelephonyServiceEvent::AudioReceiveStreamFrames {
                link_id,
                frames,
                dropped,
                ..
            } if *link_id == self.link_id => {
                add(&counters.decoded, *frames);
                add(&counters.decode_dropped, *dropped);
            }
            _ => return false,
        }
        true
    }

    pub(super) fn due(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last) >= SUMMARY_EVERY
    }

    pub(super) fn summary(
        &self,
        now: Instant,
        ended: bool,
        device: Option<DeviceSide>,
    ) -> CallAudioSummary {
        let counters = &self.counters;
        CallAudioSummary {
            link: crate::short_id(&hex::encode(self.link_id)).to_string(),
            profile: profile_key(self.profile),
            frame_ms: self.profile.frame_time_ms(),
            seconds: (now.saturating_duration_since(self.started).as_secs_f64() * 10.0).round()
                / 10.0,
            ended,
            net: NetCounts {
                received: get(&counters.received),
                decoded: get(&counters.decoded),
                decode_dropped: get(&counters.decode_dropped),
                encoded: get(&counters.encoded),
                packets: get(&counters.packets),
            },
            host: device.map(|side| HostCounts {
                to_device: side.to_device,
                refused: side.refused,
                from_device: side.counts.recorded_frames,
                to_encoder: get(&counters.to_encoder),
                encoder_full: get(&counters.encoder_full),
                muted: get(&counters.muted),
                opens: side.counts.opens,
            }),
            device: device.and_then(|side| side.counts.device),
        }
    }

    /// Logs a summary and keeps it for the tunnel's memory log.
    pub(super) fn report(&mut self, now: Instant, ended: bool, device: Option<DeviceSide>) {
        self.last = now;
        let summary = self.summary(now, ended, device);
        let host = summary.host.unwrap_or(HostCounts {
            to_device: 0,
            refused: 0,
            from_device: 0,
            to_encoder: 0,
            encoder_full: 0,
            muted: 0,
            opens: 0,
        });
        let dev = summary.device.unwrap_or_default();
        tracing::info!(
            link_id = %summary.link,
            profile = summary.profile,
            seconds = summary.seconds,
            ended,
            net_received = summary.net.received,
            net_decoded = summary.net.decoded,
            net_decode_dropped = summary.net.decode_dropped,
            net_encoded = summary.net.encoded,
            net_packets = summary.net.packets,
            to_device = host.to_device,
            refused = host.refused,
            from_device = host.from_device,
            to_encoder = host.to_encoder,
            encoder_full = host.encoder_full,
            muted = host.muted,
            opens = host.opens,
            dev_reported = summary.device.is_some(),
            dev_received = dev.received,
            dev_played = dev.played,
            dev_underruns = dev.underruns,
            dev_dropped = dev.dropped,
            dev_captured = dev.captured,
            dev_unsent = dev.unsent,
            dev_restarts = dev.restarts,
            "call audio"
        );
        if let Ok(json) = serde_json::to_string(&summary) {
            self.log.push(json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: [u8; 16] = [0xb6; 16];

    fn telemetry() -> (CallTelemetry, Arc<CallAudioLog>) {
        let log = Arc::new(CallAudioLog::default());
        (
            CallTelemetry::new(LINK, Profile::QualityHigh, Arc::clone(&log)),
            log,
        )
    }

    #[test]
    fn media_events_of_its_own_call_count_hop_by_hop() {
        let (telemetry, _) = telemetry();
        assert!(telemetry.record(&TelephonyServiceEvent::MediaReceived {
            link_id: LINK,
            frames: 3,
        }));
        assert!(
            telemetry.record(&TelephonyServiceEvent::OpusReceiveStreamFrames {
                link_id: LINK,
                profile: Profile::QualityHigh,
                frames: 2,
                dropped: 1,
            })
        );
        assert!(telemetry.record(&TelephonyServiceEvent::MediaSent {
            link_id: LINK,
            frames: 4,
            packets: 4,
        }));
        assert!(
            !telemetry.record(&TelephonyServiceEvent::MediaReceived {
                link_id: [1; 16],
                frames: 9,
            }),
            "another call's frames"
        );
        telemetry.counters.pushed(5, 1, 2);
        let summary = telemetry.summary(Instant::now(), false, None);
        assert_eq!(
            summary.net,
            NetCounts {
                received: 3,
                decoded: 2,
                decode_dropped: 1,
                encoded: 4,
                packets: 4,
            }
        );
        assert!(summary.host.is_none(), "no remote device, no host side");
        let side = DeviceSide {
            to_device: 6,
            refused: 1,
            counts: DeviceCounts {
                recorded_frames: 9,
                opens: 2,
                device: Some(AudioDeviceStats {
                    played: 5,
                    underruns: 1,
                    ..AudioDeviceStats::default()
                }),
            },
        };
        let summary = telemetry.summary(Instant::now(), true, Some(side));
        assert_eq!(
            summary.host,
            Some(HostCounts {
                to_device: 6,
                refused: 1,
                from_device: 9,
                to_encoder: 5,
                encoder_full: 1,
                muted: 2,
                opens: 2,
            })
        );
        assert_eq!(summary.device.unwrap().played, 5);
    }

    #[test]
    fn a_report_is_kept_for_the_tunnel_and_the_next_waits_its_turn() {
        let (mut telemetry, log) = telemetry();
        let start = Instant::now();
        assert!(!telemetry.due(start));
        assert!(telemetry.due(start + SUMMARY_EVERY));
        telemetry.report(start + SUMMARY_EVERY, false, None);
        assert!(!telemetry.due(start + SUMMARY_EVERY + Duration::from_secs(1)));
        telemetry.report(start + SUMMARY_EVERY * 2, true, None);
        let (first, json) = log.after(0).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["ended"], false);
        assert_eq!(value["profile"], "quality_high");
        assert_eq!(value["frame_ms"], 60);
        assert!(value.get("host").is_none());
        let (second, json) = log.after(first).unwrap();
        assert!(second > first);
        assert!(json.contains("\"ended\":true"));
        assert!(log.after(second).is_none());
    }
}
