//! An app coming back to the foreground asks for an inbox check soon, instead
//! of at the next scheduled one.

use std::sync::Arc;

use ratspeak_host::commands::system::apply_foreground_state;
use ratspeak_host::{config::DashboardConfig, db, state::AppState};

#[tokio::test]
async fn an_app_coming_back_asks_for_an_inbox_check() {
    let dir = tempfile::tempdir().unwrap();
    let pool = db::init_pool(dir.path()).unwrap();
    db::init_schema(&pool).unwrap();
    let state = Arc::new(AppState::new(
        DashboardConfig::new(dir.path().to_owned()),
        pool,
        Arc::new(ratspeak_common::NoopEmitter),
    ));

    apply_foreground_state(Arc::clone(&state), false)
        .await
        .unwrap();
    state.take_inbox_check_nudge();
    apply_foreground_state(Arc::clone(&state), true)
        .await
        .unwrap();
    assert!(state.take_inbox_check_nudge());
    apply_foreground_state(Arc::clone(&state), true)
        .await
        .unwrap();
    assert!(!state.take_inbox_check_nudge(), "only on the way back");
}
