//! IPC abstraction. The runtime emits events through this trait so it stays
//! free of any `tauri` dependency. The host's `EventBus` implements it and
//! relays events to attached apps.

use ratspeak_api::Event;
use serde_json::Value;

/// Non-sensitive failure classification for an event-bus enqueue attempt.
///
/// Variants deliberately carry no source error or payload context so callers
/// can report recorder health without retaining application data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EmitError {
    #[error("event emit was rejected")]
    Rejected,
    #[error("event emitter is unavailable")]
    Unavailable,
    /// From work whose identity session or runtime run has ended.
    #[error("event from an ended session")]
    Stale,
}

pub trait Emitter: Send + Sync {
    /// Attempts to enqueue an event for broadcast. Emit through [`EmitEvent`],
    /// which takes the name and payload from the contract.
    fn try_emit(&self, event: &str, payload: Value) -> Result<(), EmitError>;
}

/// Emits the contract's events.
pub trait EmitEvent {
    fn try_emit_event<E: Event>(&self, payload: &E::Payload) -> Result<(), EmitError>;

    /// Best effort: a dropped event is not the caller's failure.
    fn emit_event<E: Event>(&self, payload: &E::Payload) {
        let _ = self.try_emit_event::<E>(payload);
    }
}

impl<T: Emitter + ?Sized> EmitEvent for T {
    fn try_emit_event<E: Event>(&self, payload: &E::Payload) -> Result<(), EmitError> {
        let payload = serde_json::to_value(payload).map_err(|_| {
            tracing::warn!(
                event_name = E::NAME,
                reason = "encode_failed",
                "event not emitted"
            );
            EmitError::Rejected
        })?;
        self.try_emit(E::NAME, payload)
    }
}

/// Drops every emit. Useful for headless tests where there's no IPC peer.
pub struct NoopEmitter;

impl Emitter for NoopEmitter {
    fn try_emit(&self, _event: &str, _payload: Value) -> Result<(), EmitError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct RejectingEmitter {
        attempts: AtomicUsize,
    }

    impl Emitter for RejectingEmitter {
        fn try_emit(&self, _event: &str, _payload: Value) -> Result<(), EmitError> {
            self.attempts.fetch_add(1, Ordering::Relaxed);
            Err(EmitError::Rejected)
        }
    }

    #[test]
    fn noop_try_emit_succeeds() {
        assert_eq!(NoopEmitter.try_emit("ignored", Value::Null), Ok(()));
    }

    #[test]
    fn best_effort_emit_attempts_and_suppresses_failure() {
        let emitter = RejectingEmitter {
            attempts: AtomicUsize::new(0),
        };
        let total = ratspeak_api::messaging::UnreadCount { count: 1 };

        emitter.emit_event::<ratspeak_api::events::UnreadTotal>(&total);

        assert_eq!(emitter.attempts.load(Ordering::Relaxed), 1);
        assert_eq!(
            emitter.try_emit_event::<ratspeak_api::events::UnreadTotal>(&total),
            Err(EmitError::Rejected)
        );
    }
}
