//! A send carries the identity it was written under and the client's id for
//! it. Under another identity it is refused; retried with an id the host has
//! seen, it answers with the message the first attempt made and sends nothing.

mod support;

use std::sync::Arc;

use ratspeak_host::{config::DashboardConfig, db, state::AppState};
use serde_json::{Value, json};

const CLIENT: &str = "out_0123456789abcdef0123456789abcdef";

// No LXMF runtime: anything that reached the network would fail there.
fn state_with_alice() -> (Arc<AppState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let pool = db::init_pool(dir.path()).unwrap();
    db::init_schema(&pool).unwrap();
    db::save_identity(&pool, "alice", &"11".repeat(16), "Alice", "Alice");
    db::set_active_identity(&pool, "alice").unwrap();
    let state = Arc::new(AppState::new(
        DashboardConfig::new(dir.path().to_owned()),
        pool,
        Arc::new(ratspeak_common::NoopEmitter),
    ));
    (state, dir)
}

fn sends(client: &str, identity: &str) -> Vec<(&'static str, Value)> {
    let dest = "ab".repeat(16);
    let common = json!({
        "dest_hash": dest,
        "content": "hello",
        "client_msg_id": client,
        "identity_hash": identity,
        "staging_token": "gone-with-the-host",
    });
    [
        "send_lxmf_message",
        "send_lxmf_reply",
        "send_lxmf_propagated",
        "send_lxmf_with_attachment",
        "send_lxmf_with_staged_attachment",
        "send_lxmf_voice_message",
    ]
    .into_iter()
    .map(|command| (command, json!({ "args": common })))
    .collect()
}

#[test]
fn a_retried_send_answers_with_the_message_it_already_made() {
    let (state, _dir) = state_with_alice();
    let msg_id = "cd".repeat(32);
    db::save_outbound_message(
        &state.db,
        &db::OutboundMessage {
            msg_id: &msg_id,
            identity_id: "alice",
            client_msg_id: Some(CLIENT),
            destination: &"ab".repeat(16),
            content: "hello",
            delivery_method: "direct",
            resend: db::Resend {
                preference: "auto",
                profile: "message",
                message: b"parts",
            },
            ..db::OutboundMessage::default()
        },
    )
    .unwrap();

    for (command, args) in sends(CLIENT, "ALICE") {
        let outcome = support::invoke(&state, command, args)
            .unwrap_or_else(|error| panic!("{command}: {error}"));
        assert_eq!(outcome["msg_id"], msg_id.as_str(), "{command}");
        assert_eq!(outcome["client_msg_id"], CLIENT, "{command}");
        assert!(outcome.get("cancelled").is_none(), "{command}");
        assert!(
            outcome.get("file").is_none(),
            "{command}: a text message stored no file"
        );
    }

    let other = "out_ffffffffffffffffffffffffffffffff";
    let fresh = support::invoke(
        &state,
        "send_lxmf_message",
        sends(other, "alice")[0].1.clone(),
    );
    assert_eq!(
        fresh.unwrap_err()["code"],
        "lxmf_not_initialized",
        "a new id is a new send"
    );
}

#[test]
fn a_retried_photo_send_names_the_file_it_stored() {
    let (state, _dir) = state_with_alice();
    let msg_id = "cd".repeat(32);
    db::save_outbound_message(
        &state.db,
        &db::OutboundMessage {
            msg_id: &msg_id,
            identity_id: "alice",
            client_msg_id: Some(CLIENT),
            destination: &"ab".repeat(16),
            delivery_method: "direct",
            image_name: "IMG_1.jpg",
            image_stored_name: "IMG_1_a1b2c3d4.jpg",
            resend: db::Resend {
                preference: "auto",
                profile: "attachment",
                message: b"parts",
            },
            ..db::OutboundMessage::default()
        },
    )
    .unwrap();

    let (command, args) = sends(CLIENT, "alice").remove(4);
    assert_eq!(command, "send_lxmf_with_staged_attachment");
    let outcome = support::invoke(&state, command, args).unwrap();
    assert_eq!(outcome["msg_id"], msg_id.as_str());
    assert_eq!(
        outcome["file"],
        json!({ "filename": "IMG_1.jpg", "stored_name": "IMG_1_a1b2c3d4.jpg" })
    );
}

#[test]
fn a_send_written_under_another_identity_is_refused() {
    let (state, _dir) = state_with_alice();
    db::save_outbound_message(
        &state.db,
        &db::OutboundMessage {
            msg_id: &"cd".repeat(32),
            identity_id: "alice",
            client_msg_id: Some(CLIENT),
            resend: db::Resend {
                preference: "auto",
                profile: "message",
                message: b"parts",
            },
            ..db::OutboundMessage::default()
        },
    )
    .unwrap();

    for (command, args) in sends(CLIENT, "bob") {
        let refused = support::invoke(&state, command, args).unwrap_err();
        assert_eq!(refused["code"], "conflict", "{command}: {refused}");
    }
}
