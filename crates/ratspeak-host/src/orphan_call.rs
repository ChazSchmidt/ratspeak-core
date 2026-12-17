//! A call no one can see on a computer: the last Ratspeak quit or crashed
//! during a call or a ring. The host holds the microphone there, so the far
//! side would keep hearing the room. It ends [`GRACE`] after the last
//! Ratspeak's connection closed, unless one came back in time, and a Ratspeak
//! that comes back resumes it from `voice_status`.
//!
//! Phones never end one this way: Ratspeak's link pauses or closes in the
//! background while CallKit or Telecom rings and carries the call, so the
//! person or the far side ends it, and a call whose audio device went waits
//! muted for the next.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::state::AppState;

pub(crate) const GRACE: Duration = Duration::from_secs(10);

/// A phone's host: its messenger's connection comes and goes with the window.
const PHONE: bool = cfg!(any(target_os = "ios", target_os = "android"));

/// Counts every Ratspeak attaching and leaving, so a wait can tell whether
/// one came back.
#[derive(Default)]
pub(crate) struct OrphanCall {
    changes: Arc<AtomicU64>,
}

impl OrphanCall {
    /// A Ratspeak attached.
    pub(crate) fn messenger_attached(&self) {
        self.changes.fetch_add(1, Ordering::SeqCst);
    }

    /// A Ratspeak's connection closed; `none_left` when it was the last.
    pub(crate) fn messenger_left(&self, state: &Arc<AppState>, none_left: bool) {
        let Some(wait) = self.left(PHONE, none_left, call_live(state)) else {
            return;
        };
        let state = Arc::clone(state);
        tokio::spawn(async move {
            if wait.outlived(|| call_live(&state)).await {
                tracing::info!(reason = "no_messenger", "call ended");
                end(&state).await;
            }
        });
    }

    /// The wait a leaving starts: only on a computer, for the last Ratspeak,
    /// during a call or a ring.
    fn left(&self, phone: bool, none_left: bool, call_live: bool) -> Option<Wait> {
        let left = self.changes.fetch_add(1, Ordering::SeqCst) + 1;
        (!phone && none_left && call_live).then(|| Wait {
            left,
            changes: Arc::clone(&self.changes),
        })
    }
}

struct Wait {
    left: u64,
    changes: Arc<AtomicU64>,
}

impl Wait {
    /// After [`GRACE`]: no Ratspeak came back and the call still runs.
    async fn outlived(self, call_live: impl Fn() -> bool) -> bool {
        tokio::time::sleep(GRACE).await;
        self.left == self.changes.load(Ordering::SeqCst) && call_live()
    }
}

/// A ringing call counts: `active_call` holds it from the first ring.
#[cfg(feature = "lxst-voice")]
fn call_live(state: &AppState) -> bool {
    crate::voice::voice_status(state)
        .snapshot
        .is_some_and(|snapshot| snapshot.active_call.is_some())
}

#[cfg(not(feature = "lxst-voice"))]
fn call_live(_: &AppState) -> bool {
    false
}

#[cfg(feature = "lxst-voice")]
async fn end(state: &Arc<AppState>) {
    if crate::voice::hangup(state).await.is_err() {
        tracing::warn!(reason = "hangup_failed", "call not ended");
    }
}

#[cfg(not(feature = "lxst-voice"))]
async fn end(_: &Arc<AppState>) {}

#[cfg(test)]
mod tests {
    use super::*;

    const COMPUTER: bool = false;
    const A_PHONE: bool = true;

    #[test]
    fn a_phone_keeps_a_ring_and_a_call_when_its_window_pauses_or_closes() {
        let calls = OrphanCall::default();
        calls.messenger_attached();
        // A ring and a call alike are the active call; the background pause
        // and a process iOS or Android ended both close the connection.
        assert!(calls.left(A_PHONE, true, true).is_none());
        assert!(calls.left(COMPUTER, true, true).is_some());
        assert_eq!(PHONE, cfg!(any(target_os = "ios", target_os = "android")));
    }

    #[tokio::test(start_paused = true)]
    async fn a_computer_ends_a_ring_or_a_call_ten_seconds_after_ratspeak_quits() {
        let calls = OrphanCall::default();
        calls.messenger_attached();
        let wait = calls
            .left(COMPUTER, true, true)
            .expect("the last Ratspeak quit");
        let run = tokio::spawn(wait.outlived(|| true));
        tokio::time::sleep(GRACE - Duration::from_millis(100)).await;
        assert!(!run.is_finished(), "ended before the grace");
        assert!(run.await.unwrap(), "the call outlived Ratspeak");
        assert_eq!(GRACE, Duration::from_secs(10));
    }

    #[tokio::test(start_paused = true)]
    async fn a_ratspeak_that_reopens_in_time_keeps_the_call() {
        let calls = OrphanCall::default();
        calls.messenger_attached();
        let wait = calls.left(COMPUTER, true, true).unwrap();
        let run = tokio::spawn(wait.outlived(|| true));
        tokio::time::sleep(GRACE / 2).await;
        calls.messenger_attached();
        assert!(!run.await.unwrap(), "reopened within the grace");

        // Another Ratspeak still there, or a call that already ended.
        calls.messenger_attached();
        assert!(calls.left(COMPUTER, false, true).is_none());
        assert!(calls.left(COMPUTER, true, false).is_none());
        let wait = calls.left(COMPUTER, true, true).unwrap();
        assert!(!wait.outlived(|| false).await, "the call ended on its own");
    }
}
