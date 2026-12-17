//! Ratspeak Core's iPhone tunnel resizes no photo, so Ratspeak prepares
//! one in its own process and stages it `prepared`; the host takes it as an
//! image without preparing it, and checks it at send.

mod support;

use std::sync::Arc;

use ratspeak_host::profile::Profile;
use ratspeak_host::{config::DashboardConfig, db, state::AppState};
use serde_json::{Value, json};

fn state(profile: Profile) -> (Arc<AppState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let pool = db::init_pool(dir.path()).unwrap();
    db::init_schema(&pool).unwrap();
    db::save_identity(&pool, "alice", &"11".repeat(16), "Alice", "Alice");
    db::set_active_identity(&pool, "alice").unwrap();
    let limits = ratspeak_runtime::limits::RuntimeLimits {
        profile,
        ..ratspeak_runtime::limits::RuntimeLimits::default()
    };
    let state = Arc::new(AppState::with_limits(
        DashboardConfig::new(dir.path().to_owned()),
        pool,
        Arc::new(ratspeak_common::NoopEmitter),
        limits,
    ));
    (state, dir)
}

fn stage(state: &Arc<AppState>, prepared: bool) -> String {
    let begun = support::invoke(
        state,
        "begin_attachment_stage",
        json!({ "args": {
            "file_name": "photo.jpg",
            "mime": "image/jpeg",
            "declared_size": 4,
            "is_image": true,
            "prepared": prepared,
        } }),
    )
    .unwrap();
    let token = begun["token"].as_str().unwrap().to_owned();
    let written = support::invoke(
        state,
        "append_attachment_stage",
        json!({ "args": { "token": token, "offset": 0, "data_base64": "AAECAw==" } }),
    )
    .unwrap();
    assert_eq!(written["written"], 4);
    token
}

#[test]
fn a_tunnel_host_takes_a_photo_ratspeak_prepared_and_says_it_prepares_none_itself() {
    for (profile, prepares) in [(Profile::PacketTunnel, false), (Profile::Full, true)] {
        let (state, _dir) = state(profile);
        let limits = support::invoke(&state, "api_lxmf_limits", json!({})).unwrap();
        assert_eq!(limits["prepares_images"], prepares, "{profile:?}");

        // A photo staged as it came still waits for the host's own preparation.
        let raw = stage(&state, false);
        assert!(state.take_completed_attachment_staging(&raw).is_none());
        let refused = support::invoke(
            &state,
            "prepare_image_attachment_stage",
            json!({ "args": { "token": raw, "profile": "medium" } }),
        );
        if !prepares {
            assert_eq!(
                refused.unwrap_err()["code"],
                Value::from("bad_request"),
                "the tunnel resizes nothing"
            );
        }

        // One Ratspeak prepared is ready to send as an image, checked then.
        let prepared = stage(&state, true);
        let staged = state
            .take_completed_attachment_staging(&prepared)
            .expect("a prepared photo is ready");
        assert!(staged.is_image);
    }
}
