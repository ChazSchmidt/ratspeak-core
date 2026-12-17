//! Each identity's calls, kept as the host sees them end. Ringing or dialling
//! opens a call; the link's end, or a dial that never got a link, logs it.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use ratspeak_api::events;
use ratspeak_api::voice::{CallDirection, CallLogSummary, CallOutcome};

use crate::db;
use crate::state::AppState;

struct Call {
    identity_id: String,
    peer: String,
    direction: CallDirection,
    started_at: f64,
    answered_at: Option<f64>,
}

#[derive(Default)]
pub(super) struct CallTracker {
    calls: HashMap<[u8; 16], Call>,
    dialling: Option<Call>,
}

impl CallTracker {
    pub(super) fn ringing(&mut self, state: &AppState, link: [u8; 16], peer: String) {
        // A hang-up with no call ringing declines nothing later.
        state.voice_hangup_requested.store(false, Ordering::SeqCst);
        self.calls
            .insert(link, open(state, peer, CallDirection::Incoming));
    }

    pub(super) fn dialling(&mut self, state: &AppState, peer: String) {
        self.dialling = Some(open(state, peer, CallDirection::Outgoing));
    }

    pub(super) fn linked(&mut self, state: &AppState, link: [u8; 16], peer: String) {
        let call = self
            .dialling
            .take()
            .filter(|call| call.peer == peer)
            .unwrap_or_else(|| open(state, peer, CallDirection::Outgoing));
        self.calls.insert(link, call);
    }

    /// The call on `link` is talking now.
    pub(super) fn answered(&mut self, link: [u8; 16]) {
        if let Some(call) = self.calls.get_mut(&link) {
            call.answered_at.get_or_insert_with(now);
        }
    }

    /// A dial that got no link.
    pub(super) fn failed(&mut self, state: &AppState, peer: &str) {
        if let Some(call) = self.dialling.take_if(|call| call.peer == peer) {
            log(state, call, CallOutcome::Failed, 0);
        }
    }

    pub(super) fn ended(&mut self, state: &AppState, link: [u8; 16]) {
        let hung_up_here = state.voice_hangup_requested.swap(false, Ordering::SeqCst);
        let Some(call) = self.calls.remove(&link) else {
            return;
        };
        let (outcome, duration) = match (call.answered_at, call.direction) {
            (Some(answered_at), _) => (
                CallOutcome::Answered,
                (now() - answered_at).max(0.0).round() as u64,
            ),
            (None, CallDirection::Incoming) if hung_up_here => (CallOutcome::Declined, 0),
            (None, CallDirection::Incoming) => (CallOutcome::Missed, 0),
            (None, CallDirection::Outgoing) => (CallOutcome::NoAnswer, 0),
        };
        // A call that rang out replaces its ringing alert with a missed one.
        state.note_call_outcome(hex::encode(link), outcome);
        log(state, call, outcome, duration);
    }
}

fn open(state: &AppState, peer: String, direction: CallDirection) -> Call {
    Call {
        identity_id: crate::helpers::active_identity_id(state),
        peer,
        direction,
        started_at: now(),
        answered_at: None,
    }
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn word<T: serde::Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn log(state: &AppState, call: Call, outcome: CallOutcome, duration_secs: u64) {
    let pool = state.db.clone();
    let identity_id = call.identity_id.clone();
    let written = db::record_call(
        &pool,
        &call.identity_id,
        &call.peer,
        &word(call.direction),
        &word(outcome),
        call.started_at,
        duration_secs,
    );
    if written.is_err() {
        tracing::warn!(reason = "call_log_write_failed", "a call was not logged");
        return;
    }
    // Another identity's call changes nothing this session shows.
    if crate::helpers::active_identity_id(state) == identity_id {
        state.emit::<events::CallLogChanged>(&CallLogSummary {
            missed_unseen: db::missed_unseen_calls(&pool, &identity_id),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AppState {
        let pool = r2d2::Pool::builder()
            .max_size(1)
            .build(r2d2_sqlite::SqliteConnectionManager::memory())
            .unwrap();
        db::init_schema(&pool).unwrap();
        db::save_identity(&pool, "owner", "lxmf-owner", "Me", "Me");
        db::set_active_identity(&pool, "owner").unwrap();
        let config = ratspeak_common::config::DashboardConfig::new(
            std::env::temp_dir().join(format!("ratspeak-call-log-{}", std::process::id())),
        );
        AppState::new(
            config,
            pool,
            std::sync::Arc::new(ratspeak_common::NoopEmitter),
        )
    }

    fn logged(state: &AppState) -> Vec<(String, String, String, u64)> {
        db::call_history(&state.db, "owner", 50, None)
            .unwrap()
            .into_iter()
            .rev()
            .map(|call| (call.peer, call.direction, call.outcome, call.duration_secs))
            .collect()
    }

    #[test]
    fn each_call_is_logged_once_with_how_it_ended() {
        let state = state();
        let mut calls = CallTracker::default();
        // Rang out unanswered, then one answered.
        calls.ringing(&state, [1; 16], "alice".into());
        calls.ended(&state, [1; 16]);
        calls.ringing(&state, [2; 16], "alice".into());
        calls.answered([2; 16]);
        calls.ended(&state, [2; 16]);
        // Declined here.
        calls.ringing(&state, [3; 16], "bob".into());
        state.voice_hangup_requested.store(true, Ordering::SeqCst);
        calls.ended(&state, [3; 16]);
        // Out: no link, then no answer.
        calls.dialling(&state, "carol".into());
        calls.failed(&state, "carol");
        calls.dialling(&state, "carol".into());
        calls.linked(&state, [4; 16], "carol".into());
        calls.ended(&state, [4; 16]);
        // A link the log never saw open ends nothing.
        calls.ended(&state, [9; 16]);

        assert_eq!(
            logged(&state),
            [
                ("alice".into(), "incoming".into(), "missed".into(), 0),
                ("alice".into(), "incoming".into(), "answered".into(), 0),
                ("bob".into(), "incoming".into(), "declined".into(), 0),
                ("carol".into(), "outgoing".into(), "failed".into(), 0),
                ("carol".into(), "outgoing".into(), "no_answer".into(), 0),
            ]
        );
        assert_eq!(db::missed_unseen_calls(&state.db, "owner"), 1);
    }

    // The host's alerts read how a call ended as its last event goes out.
    #[test]
    fn how_a_call_ended_is_kept_for_its_link_until_read() {
        let state = state();
        let mut calls = CallTracker::default();
        let link = |byte: u8| hex::encode([byte; 16]);
        calls.ringing(&state, [1; 16], "alice".into());
        calls.ended(&state, [1; 16]);
        assert_eq!(state.take_call_outcome(&link(2)), None, "another link");
        assert_eq!(state.take_call_outcome(&link(1)), Some(CallOutcome::Missed));
        assert_eq!(state.take_call_outcome(&link(1)), None, "read once");

        calls.ringing(&state, [2; 16], "alice".into());
        state.voice_hangup_requested.store(true, Ordering::SeqCst);
        calls.ended(&state, [2; 16]);
        assert_eq!(
            state.take_call_outcome(&link(2)),
            Some(CallOutcome::Declined)
        );
        calls.ringing(&state, [3; 16], "alice".into());
        calls.answered([3; 16]);
        calls.ended(&state, [3; 16]);
        assert_eq!(
            state.take_call_outcome(&link(3)),
            Some(CallOutcome::Answered)
        );
        calls.ended(&state, [9; 16]);
        assert_eq!(state.take_call_outcome(&link(9)), None, "a link never seen");
    }
}
