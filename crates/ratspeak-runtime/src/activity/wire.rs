//! Activity as the contract carries it. The recorder's own types keep their
//! construction invariants; clients get `ratspeak_api::activity`.

use ratspeak_api::activity as wire;

use super::health::ActivityHealthSnapshot;
use super::query::{ActivityRevealResultV1, ActivitySafeCopyResultV1};
use super::replay::{
    ActivityBatchV1, ActivityCaptureState, ActivityReplayResultV1, ActivityStatusV1,
    ActivityTraceStateV1, ActivityWorkerState,
};
use super::schema::{
    ActivityArea, ActivityAttributeKey, ActivityAttributeV1, ActivityDirection, ActivityEventV1,
    ActivityOutcome, ActivitySeverity, ActivityValueV1, CaptureProfile, DecimalU64, EndpointClass,
    IdentifierKind,
};

/// `From` between enums whose variants match one to one.
macro_rules! same_variants {
    ($($from:ident => $to:ident { $($variant:ident),* $(,)? })*) => {$(
        impl From<$from> for wire::$to {
            fn from(value: $from) -> Self {
                match value {
                    $($from::$variant => Self::$variant,)*
                }
            }
        }
    )*};
}

same_variants! {
    ActivityArea => ActivityArea {
        Network, Interfaces, Links, Messages, Channels, Calls, Apps, Ratspeak,
    }
    ActivitySeverity => ActivitySeverity { Info, Warning, Error }
    CaptureProfile => CaptureProfile { Normal, Trace }
    ActivityDirection => ActivityDirection { Local, Inbound, Outbound, None }
    ActivityOutcome => ActivityOutcome {
        Started, Progress, Success, Degraded, Rejected, Failed, TimedOut, Dropped, None,
    }
    ActivityAttributeKey => ActivityAttributeKey {
        App, Attempts, ByteLength, Capability, Command, Count, Destination, DroppedCount,
        Duplicate, DurationMs, Endpoint, EvictedCount, Hops, Hub, Identity, Interface,
        InterfaceClass, Link, MaxMessageBytes, MaxNickBytes, MaxRoomBytes, MaxRooms, Mdu,
        Message, Method, Percent, Profile, ProtocolVersion, RatePerMinute, RejectedCount,
        Reason, Room, RttMs, SampledCount, Session, SourceArea, State, StoppedBeforeMs,
        TimeSpanMs, Validation,
    }
    IdentifierKind => IdentifierKind {
        Destination, Hub, Identity, Link, Message, Peer, Room, Session,
    }
    EndpointClass => EndpointClass { Bluetooth, Local, Serial, Tcp, Udp, Unknown }
    ActivityCaptureState => CaptureState { Off, Capturing, Stopped }
    ActivityWorkerState => WorkerState {
        Starting, Running, Recovering, Recovered, Unavailable, Shutdown,
    }
}

impl From<DecimalU64> for wire::DecimalU64 {
    fn from(value: DecimalU64) -> Self {
        Self(value.get())
    }
}

impl From<ActivityTraceStateV1> for wire::TraceState {
    fn from(trace: ActivityTraceStateV1) -> Self {
        match trace {
            ActivityTraceStateV1::Limited { remaining_ms } => Self::Limited { remaining_ms },
            ActivityTraceStateV1::UntilStopped => Self::UntilStopped,
        }
    }
}

impl From<&ActivityValueV1> for wire::ActivityValue {
    fn from(value: &ActivityValueV1) -> Self {
        match value {
            ActivityValueV1::Boolean(value) => Self::Boolean(*value),
            ActivityValueV1::Code(code) => Self::Code(code.clone()),
            ActivityValueV1::Endpoint(endpoint) => Self::Endpoint(wire::MaskedEndpoint {
                class: endpoint.class.into(),
            }),
            ActivityValueV1::Identifier(identifier) => Self::Identifier(wire::MaskedIdentifier {
                kind: identifier.kind.into(),
                pseudonym: identifier.pseudonym.clone(),
                ordinal: identifier.ordinal,
            }),
            ActivityValueV1::Label(label) => Self::Label(label.clone()),
            ActivityValueV1::Signed(value) => Self::Signed(*value),
            ActivityValueV1::Unsigned(value) => Self::Unsigned(*value),
        }
    }
}

impl From<&ActivityAttributeV1> for wire::ActivityAttribute {
    fn from(attribute: &ActivityAttributeV1) -> Self {
        Self {
            key: attribute.key.into(),
            value: (&attribute.value).into(),
        }
    }
}

impl From<&ActivityEventV1> for wire::ActivityRecord {
    fn from(event: &ActivityEventV1) -> Self {
        Self {
            version: event.version,
            sequence: event.sequence.into(),
            capture_session: event.capture_session.clone(),
            capture_generation: event.capture_generation.into(),
            timestamp_unix_ms: event.timestamp_unix_ms,
            elapsed_ms: event.elapsed_ms,
            area: event.area.into(),
            kind: event.kind.clone(),
            severity: event.severity.into(),
            capture_profile: event.capture_profile.into(),
            direction: event.direction.into(),
            outcome: event.outcome.into(),
            summary_code: event.summary_code.clone(),
            attributes: event.attributes.iter().map(Into::into).collect(),
            correlation_id: event.correlation_id.clone(),
            parent_sequence: event.parent_sequence.map(Into::into),
            count: event.count,
            first_timestamp_ms: event.first_timestamp_ms,
            last_timestamp_ms: event.last_timestamp_ms,
        }
    }
}

impl From<&ActivityHealthSnapshot> for wire::ActivityCounters {
    fn from(counters: &ActivityHealthSnapshot) -> Self {
        Self {
            ingress_full: counters.ingress_full().to_string(),
            rate_limited: counters.rate_limited().to_string(),
            oversized_invalid_rejected: counters.oversized_invalid_rejected().to_string(),
            count_limit_evicted_events: counters.count_limit_evicted_events().to_string(),
            byte_limit_evicted_events: counters.byte_limit_evicted_events().to_string(),
            ipc_failure: counters.ipc_failure().to_string(),
            replay_gap: counters.replay_gap().to_string(),
            coalesced_inputs: counters.coalesced_inputs().to_string(),
            worker_recovery: counters.worker_recovery().to_string(),
        }
    }
}

impl From<&ActivityBatchV1> for wire::ActivityBatch {
    fn from(batch: &ActivityBatchV1) -> Self {
        batch.to_wire()
    }
}

impl From<&ActivityStatusV1> for wire::ActivityStatus {
    fn from(status: &ActivityStatusV1) -> Self {
        status.to_wire()
    }
}

impl From<ActivityReplayResultV1> for wire::ActivityReplayResult {
    fn from(result: ActivityReplayResultV1) -> Self {
        match result {
            ActivityReplayResultV1::Page { page } => Self::Page {
                page: page.to_wire(),
            },
            ActivityReplayResultV1::SessionMismatch { status } => Self::SessionMismatch {
                status: (&status).into(),
            },
        }
    }
}

impl From<ActivitySafeCopyResultV1> for wire::ActivitySafeCopyResult {
    fn from(result: ActivitySafeCopyResultV1) -> Self {
        match result {
            ActivitySafeCopyResultV1::Found { version, json } => Self::Found { version, json },
            ActivitySafeCopyResultV1::NotFound { version } => Self::NotFound { version },
            ActivitySafeCopyResultV1::SessionMismatch { version, status } => {
                Self::SessionMismatch {
                    version,
                    status: Box::new((&*status).into()),
                }
            }
        }
    }
}

impl From<ActivityRevealResultV1> for wire::ActivityRevealResult {
    fn from(result: ActivityRevealResultV1) -> Self {
        match result {
            ActivityRevealResultV1::Identifier {
                version,
                key,
                kind,
                value,
            } => Self::Identifier {
                version,
                key: key.into(),
                kind: kind.into(),
                value: value.into_secret(),
            },
            ActivityRevealResultV1::Endpoint {
                version,
                key,
                class,
                value,
            } => Self::Endpoint {
                version,
                key: key.into(),
                class: class.into(),
                value: value.into_secret(),
            },
            ActivityRevealResultV1::NotRevealable { version } => Self::NotRevealable { version },
            ActivityRevealResultV1::NotFound { version } => Self::NotFound { version },
            ActivityRevealResultV1::SessionMismatch { version, status } => Self::SessionMismatch {
                version,
                status: Box::new((&*status).into()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::health::ActivityHealth;
    use super::super::replay::{ActivityReplayV1, StatusMirror};
    use super::super::schema::{ACTIVITY_SCHEMA_VERSION, MaskedEndpointV1, MaskedIdentifierV1};
    use super::*;

    fn attribute(key: ActivityAttributeKey, value: ActivityValueV1) -> ActivityAttributeV1 {
        ActivityAttributeV1 { key, value }
    }

    fn sample_event() -> ActivityEventV1 {
        ActivityEventV1 {
            version: ACTIVITY_SCHEMA_VERSION,
            sequence: DecimalU64::new(u64::MAX),
            capture_session: "capture".to_string(),
            capture_generation: DecimalU64::new(3),
            timestamp_unix_ms: 1_700_000_000_000,
            elapsed_ms: 12,
            area: ActivityArea::Messages,
            kind: "lxmf.delivery.progress".to_string(),
            severity: ActivitySeverity::Warning,
            capture_profile: CaptureProfile::Trace,
            direction: ActivityDirection::Outbound,
            outcome: ActivityOutcome::TimedOut,
            summary_code: "summary".to_string(),
            attributes: vec![
                attribute(
                    ActivityAttributeKey::Duplicate,
                    ActivityValueV1::Boolean(true),
                ),
                attribute(
                    ActivityAttributeKey::Method,
                    ActivityValueV1::Code("direct".into()),
                ),
                attribute(
                    ActivityAttributeKey::Endpoint,
                    ActivityValueV1::Endpoint(MaskedEndpointV1 {
                        class: EndpointClass::Tcp,
                    }),
                ),
                attribute(
                    ActivityAttributeKey::Destination,
                    ActivityValueV1::Identifier(MaskedIdentifierV1 {
                        kind: IdentifierKind::Destination,
                        pseudonym: "p1".to_string(),
                        ordinal: Some(4),
                    }),
                ),
                attribute(
                    ActivityAttributeKey::Identity,
                    ActivityValueV1::Identifier(MaskedIdentifierV1 {
                        kind: IdentifierKind::Identity,
                        pseudonym: "p2".to_string(),
                        ordinal: None,
                    }),
                ),
                attribute(ActivityAttributeKey::RttMs, ActivityValueV1::Signed(-1)),
                attribute(
                    ActivityAttributeKey::ByteLength,
                    ActivityValueV1::Unsigned(9),
                ),
            ],
            correlation_id: Some("c".to_string()),
            parent_sequence: Some(DecimalU64::new(2)),
            count: 5,
            first_timestamp_ms: Some(1),
            last_timestamp_ms: Some(2),
        }
    }

    fn same_json<T: serde::Serialize, W: serde::Serialize>(
        recorder: T,
        convert: impl FnOnce(T) -> W,
    ) {
        let expected = serde_json::to_value(&recorder).unwrap();
        assert_eq!(serde_json::to_value(convert(recorder)).unwrap(), expected);
    }

    #[test]
    fn the_contract_carries_exactly_what_the_recorder_serializes() {
        let full = sample_event();
        let sparse = ActivityEventV1 {
            attributes: Vec::new(),
            correlation_id: None,
            parent_sequence: None,
            first_timestamp_ms: None,
            last_timestamp_ms: None,
            ..full.clone()
        };
        let batch = ActivityBatchV1::new("capture".to_string(), vec![full, sparse]).unwrap();
        assert_eq!(
            serde_json::to_value(&batch).unwrap(),
            serde_json::to_value(wire::ActivityBatch::from(&batch)).unwrap()
        );

        let mirror = StatusMirror::new();
        let off = mirror.snapshot(ActivityHealth::new().snapshot(), None);
        mirror.update(|fields| {
            fields.capture_session = Some("capture".to_string());
            fields.state = ActivityCaptureState::Capturing;
            fields.profile = Some(CaptureProfile::Trace);
            fields.oldest = Some(1);
            fields.latest = Some(u64::MAX);
            fields.worker_state = ActivityWorkerState::Recovered;
        });
        let tracing = mirror.snapshot(ActivityHealth::new().snapshot(), None);
        for status in [off, tracing] {
            assert_eq!(
                serde_json::to_value(&status).unwrap(),
                serde_json::to_value(wire::ActivityStatus::from(&status)).unwrap()
            );
        }
    }

    #[test]
    fn query_results_carry_exactly_what_the_recorder_serializes() {
        let status = StatusMirror::new().snapshot(ActivityHealth::new().snapshot(), None);
        let page = ActivityReplayV1::new(
            "capture".to_string(),
            vec![sample_event()],
            Some(1),
            Some(u64::MAX),
            Some(2),
            true,
            true,
            ActivityHealth::new().snapshot(),
        );
        for result in [
            ActivityReplayResultV1::Page { page },
            ActivityReplayResultV1::SessionMismatch {
                status: status.clone(),
            },
        ] {
            same_json(result, wire::ActivityReplayResult::from);
        }
        for result in [
            ActivityRevealResultV1::identifier(
                ActivityAttributeKey::Destination,
                IdentifierKind::Destination,
                "31".repeat(16),
            ),
            ActivityRevealResultV1::endpoint(
                ActivityAttributeKey::Endpoint,
                EndpointClass::Tcp,
                "127.0.0.1:4242".to_string(),
            ),
            ActivityRevealResultV1::not_revealable(),
            ActivityRevealResultV1::not_found(),
            ActivityRevealResultV1::session_mismatch(status),
        ] {
            same_json(result, wire::ActivityRevealResult::from);
        }
    }
}
