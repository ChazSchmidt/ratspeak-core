//! The host keeps Hide callers and, on iPhone, whether Ratspeak
//! Core may post, beside Previews, and tells every app when any changes.

mod support;

use std::sync::{Arc, Mutex};

use ratspeak_host::{config::DashboardConfig, db, state::AppState};
use serde_json::{Value, json};

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl ratspeak_common::Emitter for Events {
    fn try_emit(&self, event: &str, payload: Value) -> Result<(), ratspeak_common::EmitError> {
        self.0.lock().unwrap().push((event.to_owned(), payload));
        Ok(())
    }
}

#[test]
fn hide_callers_and_cores_alerts_are_kept_beside_previews_and_announced() {
    let dir = tempfile::tempdir().unwrap();
    let pool = db::init_pool(dir.path()).unwrap();
    db::init_schema(&pool).unwrap();
    let events = Arc::new(Events::default());
    let state = Arc::new(AppState::new(
        DashboardConfig::new(dir.path().to_owned()),
        pool,
        events.clone(),
    ));
    let read = || support::invoke(&state, "api_notification_settings", json!({})).unwrap();
    let fresh = read();
    assert_eq!(fresh["hide_callers"], false, "off by default");
    assert!(
        fresh.get("core_alerts").is_none(),
        "unknown until Ratspeak Core says"
    );

    let set = support::invoke(&state, "set_hide_callers", json!({ "enabled": true })).unwrap();
    assert_eq!(set["hide_callers"], true);
    assert_eq!(read()["hide_callers"], true);
    let set = support::invoke(
        &state,
        "set_core_alerts_allowed",
        json!({ "allowed": false }),
    )
    .unwrap();
    assert_eq!(set["core_alerts"], false);
    assert_eq!(set["hide_callers"], true, "one leaves the other");
    let set = support::invoke(
        &state,
        "set_notification_preview",
        json!({ "preview": "name_only" }),
    )
    .unwrap();
    assert_eq!(set["hide_callers"], true, "Previews keeps Hide callers");
    assert_eq!(set["core_alerts"], false);
    support::invoke(&state, "set_hide_callers", json!({ "enabled": false })).unwrap();
    support::invoke(
        &state,
        "set_core_alerts_allowed",
        json!({ "allowed": true }),
    )
    .unwrap();
    let now = read();
    assert_eq!(
        (now["hide_callers"].clone(), now["core_alerts"].clone()),
        (json!(false), json!(true))
    );

    // Each change reaches every app as the settings, so an iPhone registration follows it.
    let announced: Vec<Value> = events
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(name, _)| name == "notification_preview_updated")
        .map(|(_, payload)| payload.clone())
        .collect();
    assert_eq!(announced.len(), 5);
    assert_eq!(announced[0]["hide_callers"], true);
    assert_eq!(announced[1]["core_alerts"], false);
    assert_eq!(announced[4]["core_alerts"], true);
}
