//! LRGP commands. `send_game_action` returns a `GameActionResult`;
//! state broadcasts go via `AppHandle::emit`.

use std::sync::Arc;

use crate::State;
use ratspeak_api::events;
use ratspeak_api::games::{
    DeletedGameSession, GameActionResult, GameManifest, GameSession, ResendLastGameActionArgs,
    SendGameActionArgs,
};
use serde_json::json;

use crate::commands::shared::{SessionStateSave, emit_game_sessions, json_to_rmpv_map};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::helpers::{active_lxmf_hash, diagnostic_short_protocol_id, sanitize_text, validate_hex};
use crate::state::AppState;

fn short_hex(s: &str) -> &str {
    diagnostic_short_protocol_id(s).unwrap_or("invalid")
}

/// A move handed to LXMF: its session takes the delivery outcome, and Activity
/// shows it queued, as a chat message is.
fn track_sent_game_action(
    state: &Arc<AppState>,
    origin: crate::state::ActivityRequestFence,
    msg_id: &str,
    meta: crate::state::LrgpMsgMeta,
) {
    let method = hex::decode(msg_id).ok().and_then(|id| {
        let lxmf = state.lxmf.lock().ok()?;
        lxmf.as_ref()?
            .router
            .pending_outbound
            .iter()
            .find(|message| message.message_id()[..] == id[..])
            .map(|message| message.method)
    });
    if let Some(method) = method {
        crate::commands::messaging::record_lxmf_delivery_queued(
            state,
            origin,
            msg_id,
            &meta.contact_hash,
            method,
        );
    }
    ratspeak_runtime::record_game_action(
        state,
        origin,
        msg_id,
        &meta,
        ratspeak_runtime::activity::producer::LrgpActionStage::Started,
    );
    if let Ok(mut map) = state.lrgp_msg_to_session.lock() {
        map.insert(msg_id.to_string(), meta);
    }
}

fn game_action_result(
    ok: bool,
    session_id: &str,
    command: &str,
    msg_id: Option<&str>,
    reason: Option<&str>,
) -> GameActionResult {
    GameActionResult {
        ok,
        session_id: session_id.to_string(),
        command: command.to_string(),
        msg_id: msg_id.map(str::to_string),
        reason: reason.map(str::to_string),
    }
}

fn game_manifest(manifest: &lrgp::app_base::AppManifest) -> GameManifest {
    GameManifest {
        app_id: manifest.app_id.clone(),
        version: manifest.version,
        display_name: manifest.display_name.clone(),
        icon: manifest.icon.clone(),
        session_type: manifest.session_type.clone(),
        max_players: manifest.max_players,
        validation: manifest.validation.clone(),
        actions: manifest.actions.clone(),
        preferred_delivery: manifest.preferred_delivery.clone().into_iter().collect(),
        ttl: manifest.ttl.clone().into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn diagnostic_abbreviation_rejects_noncanonical_game_identifiers() {
        assert_eq!(short_hex("0123456789abcdef0123456789abcdef"), "01234567");
        for malformed in [
            "human-label",
            "0123456789abcdef",
            "0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(short_hex(malformed), "invalid");
        }
    }

    #[test]
    fn available_game_manifest_exposes_the_complete_extension_contract() {
        let router = lrgp::router::LrgpRouter::with_builtin_apps();
        let manifests = router.list_apps();
        assert!(!manifests.is_empty());

        for manifest in &manifests {
            let value = serde_json::to_value(game_manifest(manifest)).unwrap();
            for key in [
                "app_id",
                "version",
                "display_name",
                "icon",
                "session_type",
                "max_players",
                "validation",
                "actions",
                "preferred_delivery",
                "ttl",
            ] {
                assert!(value.get(key).is_some(), "missing manifest field {key}");
            }
            assert_eq!(
                value.get("app_id").and_then(Value::as_str),
                Some(manifest.app_id.as_str())
            );
        }
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::games::SendGameAction)]
pub async fn send_game_action(
    state: State<'_, Arc<AppState>>,
    args: SendGameActionArgs,
) -> AppResult<GameActionResult> {
    let state_arc: Arc<AppState> = Arc::clone(&state);
    let _game_transaction = Arc::new(state_arc.lrgp_transaction.clone().lock_owned().await);
    let activity_origin = state_arc.activity_request_fence();
    let mut dest_hash = sanitize_text(&args.dest_hash, 128);
    let app_id = sanitize_text(&args.app_id, 64);
    let command = sanitize_text(&args.command, 64);
    let mut session_id = sanitize_text(&args.session_id, 128);
    let app_version = state_arc
        .lrgp_router
        .with_app(&app_id, |app| app.version())
        .unwrap_or(1);
    let delivery_pref = if args.delivery_method.is_some() {
        crate::commands::messaging::parse_delivery_preference(args.delivery_method.as_deref())?
    } else {
        let manifest_preference = state_arc
            .lrgp_router
            .with_app(&app_id, |app| app.get_delivery_method(&command));
        crate::commands::messaging::parse_delivery_preference(manifest_preference.as_deref())?
    };

    if !validate_hex(&dest_hash, 32, 32) || app_id.is_empty() || command.is_empty() {
        let payload =
            game_action_result(false, &session_id, &command, None, Some("invalid_params"));
        state_arc.emit::<events::GameActionResult>(&payload);
        return Ok(payload);
    }
    dest_hash.make_ascii_lowercase();
    // TODO: Once Ratspeak capability discovery has been deployed long enough,
    // reject or warn for contacts that do not advertise `ratspeak.games`.
    crate::commands::messaging::validate_delivery_preference(&state_arc, delivery_pref)?;

    let _ =
        crate::commands::shared::hydrate_contact_identity_for_send(&state_arc, &dest_hash).await;
    crate::commands::messaging::ensure_propagation_ready_for_send(
        &state_arc,
        &dest_hash,
        delivery_pref,
        ratspeak_runtime::lxmf::DeliveryProfile::Lrgp,
        None,
        crate::commands::messaging::InboxSend::Unstored,
    )
    .await?;

    // LRGP turn/winner fields keyed by LXMF hash.
    let identity_id = active_lxmf_hash(&state_arc);

    // Short-circuit terminal sessions to avoid duplicate envelopes.
    if !session_id.is_empty() {
        let sid = session_id.clone();
        let id_c = identity_id.clone();
        let existing = db::spawn_db_with_lease(
            state_arc.db.clone(),
            Arc::clone(&_game_transaction),
            move |p| db::get_game_session(&p, &sid, &id_c),
        )
        .await
        .unwrap_or(None);
        if existing.is_some_and(|existing| {
            matches!(
                existing.status.as_str(),
                "declined" | "completed" | "expired"
            )
        }) {
            let payload =
                game_action_result(false, &session_id, &command, None, Some("session_terminal"));
            state_arc.emit::<events::GameActionResult>(&payload);
            return Ok(payload);
        }
    }

    let payload_json = args.payload.clone().unwrap_or_else(|| json!({}));
    let payload = json_to_rmpv_map(&payload_json);

    // Pre-dispatch snapshot for rollback. `None` = fresh CHALLENGE.
    let snapshot = state_arc
        .lrgp_router
        .snapshot_session(&app_id, &session_id, &identity_id);

    let dispatch_result = state_arc.lrgp_router.dispatch_outgoing_to(
        &app_id,
        app_version,
        &command,
        &session_id,
        &payload,
        &identity_id,
        &dest_hash,
    );

    let prepared = match dispatch_result {
        Ok(result) => result,
        Err(error) => {
            tracing::warn!(
                target: "ttt_trace",
                step = "send.dispatch_err",
                reason = "dispatch_failed",
                "dispatch_outgoing returned error"
            );
            let reason = match &error {
                lrgp::protocol::LrgpError::UnknownApp(_)
                | lrgp::protocol::LrgpError::UnsupportedVersion { .. } => "unsupported_app".into(),
                lrgp::protocol::LrgpError::UnauthorizedPeer { .. } => "unauthorized_sender".into(),
                lrgp::protocol::LrgpError::SessionExpired(_) => "session_expired".into(),
                lrgp::protocol::LrgpError::SessionNotFound(_) => "session_not_found".into(),
                lrgp::protocol::LrgpError::SessionExists(_) => "session_exists".into(),
                lrgp::protocol::LrgpError::ParticipantRequired => "invalid_params".into(),
                lrgp::protocol::LrgpError::IllegalTransition { .. } => "invalid_state".into(),
                lrgp::protocol::LrgpError::Validation { code, .. } => code.clone(),
                lrgp::protocol::LrgpError::InvalidEnvelope(_)
                | lrgp::protocol::LrgpError::EnvelopeTooLarge(_, _)
                | lrgp::protocol::LrgpError::UnsupportedAction { .. } => "protocol_error".into(),
                _ => "dispatch_failed".into(),
            };
            if matches!(&error, lrgp::protocol::LrgpError::SessionExpired(_))
                && let Some(Some(expired)) = state_arc.lrgp_router.with_app(&app_id, |app| {
                    app.get_session_record(&session_id, &identity_id)
                })
            {
                let _ = db::spawn_db_with_lease(
                    state_arc.db.clone(),
                    Arc::clone(&_game_transaction),
                    move |pool| {
                        db::save_game_session(&pool, &expired);
                    },
                )
                .await;
                emit_game_sessions(&state_arc, &identity_id, Some(&dest_hash)).await;
            }
            let payload = game_action_result(false, &session_id, &command, None, Some(&reason));
            state_arc.emit::<events::GameActionResult>(&payload);
            return Ok(payload);
        }
    };
    session_id = prepared.session_id;
    let envelope = prepared.envelope;
    let fallback_text = prepared.fallback_text;

    tracing::info!(
        target: "ttt_trace",
        step = "send.dispatch_ok",
        dest = %short_hex(&dest_hash),
        my = %short_hex(&identity_id),
        "dispatch_outgoing returned envelope"
    );

    let lrgp_fields = match lrgp::protocol::pack_lxmf_fields(&envelope) {
        Ok(fields) => fields,
        Err(_) => {
            let _ = state_arc.lrgp_router.rollback_outgoing(
                &app_id,
                &session_id,
                &identity_id,
                snapshot,
            );
            tracing::error!(
                reason = "field_pack_failed",
                "Validated LRGP envelope failed field packing"
            );
            let payload =
                game_action_result(false, &session_id, &command, None, Some("pack_failed"));
            state_arc.emit::<events::GameActionResult>(&payload);
            return Ok(payload);
        }
    };

    // Commit the locally-applied state and exact resendable envelope as one
    // durable outbox transaction before handing it to LXMF. A process crash
    // can therefore leave either no action, or a complete action that the
    // existing Resend path can recover; it cannot leave a board transition
    // without its wire envelope.
    let envelope_mp = match lrgp::protocol::pack_to_bytes(&envelope) {
        Ok(packed) => packed,
        Err(_) => {
            let _ = state_arc.lrgp_router.rollback_outgoing(
                &app_id,
                &session_id,
                &identity_id,
                snapshot,
            );
            tracing::error!(
                reason = "byte_pack_failed",
                "Validated LRGP envelope failed byte packing"
            );
            let result =
                game_action_result(false, &session_id, &command, None, Some("pack_failed"));
            state_arc.emit::<events::GameActionResult>(&result);
            return Ok(result);
        }
    };
    let mut durable_session = match state_arc
        .lrgp_router
        .with_app(&app_id, |app| {
            app.get_session_record(&session_id, &identity_id)
        })
        .flatten()
    {
        Some(session) => session,
        None => {
            let _ = state_arc.lrgp_router.rollback_outgoing(
                &app_id,
                &session_id,
                &identity_id,
                snapshot,
            );
            let result =
                game_action_result(false, &session_id, &command, None, Some("invalid_state"));
            state_arc.emit::<events::GameActionResult>(&result);
            return Ok(result);
        }
    };
    durable_session.metadata.insert(
        "delivery_state".to_string(),
        serde_json::Value::String("pending".to_string()),
    );
    let action_timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let payload_for_history = serde_json::to_string(&payload_json).unwrap_or_else(|_| "{}".into());
    let session_for_outbox = durable_session.clone();
    let command_for_outbox = command.clone();
    let sender_for_outbox = identity_id.clone();
    let envelope_for_outbox = envelope_mp.clone();
    let action_num = db::spawn_db_with_lease(
        state_arc.db.clone(),
        Arc::clone(&_game_transaction),
        move |pool| {
            db::persist_outbound_game_action(
                &pool,
                &session_for_outbox,
                &command_for_outbox,
                &payload_for_history,
                &sender_for_outbox,
                action_timestamp,
                &envelope_for_outbox,
            )
        },
    )
    .await
    .ok()
    .flatten();
    let Some(action_num) = action_num else {
        let _ =
            state_arc
                .lrgp_router
                .rollback_outgoing(&app_id, &session_id, &identity_id, snapshot);
        tracing::error!(
            reason = "outbox_commit_failed",
            "Failed to commit LRGP durable outbox"
        );
        let result = game_action_result(false, &session_id, &command, None, Some("storage_failed"));
        state_arc.emit::<events::GameActionResult>(&result);
        return Ok(result);
    };
    emit_game_sessions(&state_arc, &identity_id, Some(&dest_hash)).await;

    // One blocking task so the lxmf MutexGuard never crosses an .await.
    let st: Arc<AppState> = Arc::clone(&state_arc);
    let dh = dest_hash.clone();
    let ft = fallback_text.clone();
    let fields = lrgp_fields.clone();
    let id_c = identity_id.clone();
    let (msg_id, sender_hash) = tokio::task::spawn_blocking({
        let game_transaction = Arc::clone(&_game_transaction);
        move || {
            let _game_transaction = game_transaction;
            // While Ratspeak Core is off the move waits in the outbox.
            if st.profile().is_offline() {
                let Some((identity, source)) = crate::helpers::active_identity_snapshot(&st) else {
                    return (None, String::new());
                };
                let id = ratspeak_runtime::offline_send::queue(
                    &st.db,
                    &st.config.data_dir,
                    &identity,
                    &source,
                    ratspeak_runtime::offline_send::OfflineSend {
                        dest_hash_hex: &dh,
                        content: &ft,
                        title: "",
                        preference: delivery_pref,
                        client_msg_id: None,
                        renderer: None,
                        thread: "",
                        reply: None,
                        lrgp_fields: Some(&fields),
                        attachment: None,
                    },
                )
                .ok();
                if let Some(id) = &id {
                    st.emit::<events::LxmfStep>(&ratspeak_api::messaging::MessageStep {
                        step: "waiting".into(),
                        msg_id: Some(id.clone()),
                        reason: Some(ratspeak_runtime::offline_send::WAITING_REASON.into()),
                        ..Default::default()
                    });
                }
                return (id, source);
            }
            if let Ok(mut lxmf) = st.lxmf.lock() {
                let sender = lxmf
                    .as_ref()
                    .map(|m| m.lxmf_hash.clone())
                    .unwrap_or_default();
                let id = lxmf.as_mut().and_then(|mgr| {
                    mgr.send_message_with_lrgp_fields_preference(
                        &dh,
                        &ft,
                        &fields,
                        &st.db,
                        &id_c,
                        delivery_pref,
                    )
                });
                (id, sender)
            } else {
                (None, String::new())
            }
        }
    })
    .await
    .unwrap_or((None, String::new()));

    tracing::info!(
        target: "ttt_trace",
        step = "send.lxmf_submitted",
        msg_id_some = msg_id.is_some(),
        msg_id = %msg_id.as_deref().map(short_hex).unwrap_or(""),
        sender = %short_hex(&sender_hash),
        "LXMF send_message_with_lrgp_fields returned"
    );

    match msg_id {
        Some(id) => {
            crate::commands::messaging::schedule_announce_after_user_send_from_origin(
                &state_arc,
                &dest_hash,
                activity_origin,
            );
            track_sent_game_action(
                &state_arc,
                activity_origin,
                &id,
                crate::state::LrgpMsgMeta {
                    session_id: session_id.clone(),
                    identity_id: identity_id.clone(),
                    contact_hash: dest_hash.clone(),
                    app_id: app_id.clone(),
                    command: command.clone(),
                    sent_at: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs_f64(),
                },
            );
            state_arc.lxmf_notify.notify_one();

            if let Some(session_state) = state_arc.lrgp_router.with_app(&app_id, |app| {
                app.get_session_state(&session_id, &identity_id)
            }) {
                crate::commands::shared::save_session_from_state(
                    &state_arc,
                    Arc::clone(&_game_transaction),
                    SessionStateSave {
                        session_id: &session_id,
                        identity_id: &identity_id,
                        app_id: &app_id,
                        app_version,
                        contact_hash: &dest_hash,
                        session_state: &session_state,
                        delivery_state: Some("sending"),
                    },
                )
                .await;
                tracing::info!(
                    target: "ttt_trace",
                    step = "send.db_saved_sending",
                    "persisted session with delivery_state=sending"
                );
            }

            let payload = game_action_result(true, &session_id, &command, Some(&id), None);
            state_arc.emit::<events::GameActionResult>(&payload);
            emit_game_sessions(&state_arc, &identity_id, Some(&dest_hash)).await;
            Ok(payload)
        }
        None => {
            // Construction-time failure (LXMF not yet initialized, hex decode,
            // dest length, signing). Roll back the router, mark the session
            // failed, surface to UI; the user can use the Resend button to
            // try again. Direct's transport-layer retries
            // (MAX_DELIVERY_ATTEMPTS=5 in lxmf-core) handle wire-loss for
            // sends that *did* reach the router.
            let mgr_ready = state_arc
                .lxmf
                .lock()
                .ok()
                .map(|g| g.is_some())
                .unwrap_or(false);
            let mut reason = if mgr_ready {
                "send_failed"
            } else {
                "lxmf_not_initialized"
            };

            tracing::warn!(
                target: "ttt_trace",
                step = "send.failed",
                mgr_ready,
                reason,
                "LRGP submit failed \u{2014} rolling back"
            );

            let sid_for_rollback = session_id.clone();
            let identity_for_rollback = identity_id.clone();
            let snapshot_for_db = snapshot.clone();
            let db_rolled_back = db::spawn_db_with_lease(
                state_arc.db.clone(),
                Arc::clone(&_game_transaction),
                move |pool| {
                    db::rollback_outbound_game_action(
                        &pool,
                        &sid_for_rollback,
                        &identity_for_rollback,
                        action_num,
                        snapshot_for_db.as_ref(),
                    )
                },
            )
            .await
            .unwrap_or(false);

            if db_rolled_back {
                // The action never reached LXMF and both durable and in-memory
                // state are back at the pre-action snapshot. Do not stamp the
                // restored session as failed: there is no matching envelope
                // left to resend, and doing so could make the UI retransmit an
                // older action from this session.
                if state_arc
                    .lrgp_router
                    .rollback_outgoing(&app_id, &session_id, &identity_id, snapshot)
                    .is_err()
                {
                    tracing::warn!(
                        target: "ttt_trace",
                        step = "send.rollback_err",
                        reason = "rollback_failed",
                        "rollback_outgoing failed"
                    );
                }
            } else {
                // Keep router and DB on the same advanced state. The durable
                // envelope remains available to the explicit Resend action,
                // so this is the one failure mode that should be labelled as
                // resendable instead of rolling the board back in the UI.
                tracing::error!(
                    action_num,
                    reason = "outbox_rollback_failed",
                    "Could not roll back LRGP outbox; retaining resendable pending action"
                );
                reason = "resend_required";
                if let Some(session_state) = state_arc.lrgp_router.with_app(&app_id, |app| {
                    app.get_session_state(&session_id, &identity_id)
                }) && !session_state.is_empty()
                {
                    crate::commands::shared::save_session_from_state(
                        &state_arc,
                        Arc::clone(&_game_transaction),
                        SessionStateSave {
                            session_id: &session_id,
                            identity_id: &identity_id,
                            app_id: &app_id,
                            app_version,
                            contact_hash: &dest_hash,
                            session_state: &session_state,
                            delivery_state: Some("failed"),
                        },
                    )
                    .await;
                }
            }

            emit_game_sessions(&state_arc, &identity_id, Some(&dest_hash)).await;
            let payload = game_action_result(false, &session_id, &command, None, Some(reason));
            state_arc.emit::<events::GameActionResult>(&payload);
            Ok(payload)
        }
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::games::ListGameSessions)]
pub async fn get_all_game_sessions(state: State<'_, Arc<AppState>>) -> AppResult<Vec<GameSession>> {
    let identity_id = active_lxmf_hash(&state);
    let id_c = identity_id.clone();
    let sessions = db::spawn_db(state.db.clone(), move |p| {
        db::list_game_sessions(&p, &id_c, None, None)
    })
    .await
    .map_err(|_| AppError::internal("get_all_game_sessions db task panicked"))?;
    Ok(sessions)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::games::MarkGameRead)]
pub async fn mark_game_read(state: State<'_, Arc<AppState>>, session_id: String) -> AppResult<()> {
    let state_arc: Arc<AppState> = Arc::clone(&state);
    let session_id = sanitize_text(&session_id, 128);
    let identity_id = active_lxmf_hash(&state);
    let identity_id_for_db = identity_id.clone();
    let _ = db::spawn_db(state.db.clone(), move |p| {
        db::mark_game_read(&p, &session_id, &identity_id_for_db);
    })
    .await;
    emit_game_sessions(&state_arc, &identity_id, None).await;
    Ok(())
}

#[ratspeak_host_macros::command(contract = ratspeak_api::games::DeleteGameSession)]
pub async fn delete_game_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> AppResult<DeletedGameSession> {
    let state_arc: Arc<AppState> = Arc::clone(&state);
    let deletion = Arc::new(
        ratspeak_runtime::propagation_recovery::begin_download_deletion(Arc::clone(&state_arc))
            .await,
    );
    let _game_transaction = Arc::new(state_arc.lrgp_transaction.clone().lock_owned().await);
    let session_id = sanitize_text(&session_id, 128);
    if session_id.is_empty() {
        return Err(AppError::bad_request("session_id required"));
    }
    let identity_id = active_lxmf_hash(&state_arc);
    let sid = session_id.clone();
    let id_c = identity_id.clone();
    let (outcome, app_id) = db::spawn_db_with_lease(
        state_arc.db.clone(),
        (Arc::clone(&_game_transaction), Arc::clone(&deletion)),
        move |p| {
            let Some(session) = db::get_game_session(&p, &sid, &id_c) else {
                return ("not_found", None);
            };
            if !matches!(
                session.status.as_str(),
                "completed" | "declined" | "expired"
            ) {
                return ("active", None);
            }
            let app_id = Some(session.app_id);
            if db::admission::DurableInboundStore::from_pool(&p)
                .and_then(|store| {
                    store.delete_game_session(
                        &id_c,
                        &sid,
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs(),
                    )
                })
                .unwrap_or(false)
            {
                ("deleted", app_id)
            } else {
                ("failed", None)
            }
        },
    )
    .await
    .map_err(|_| AppError::internal("delete_game_session db task panicked"))?;
    match outcome {
        "deleted" => {}
        "not_found" => return Err(AppError::not_found("game session not found")),
        "active" => {
            return Err(AppError::conflict(
                "Active and pending games cannot be removed from history",
            ));
        }
        _ => {
            return Err(AppError::database_unavailable(
                "game session could not be removed",
            ));
        }
    }
    if let Some(app_id) = app_id
        && state_arc
            .lrgp_router
            .remove_session(&app_id, &session_id, &identity_id)
            .is_err()
    {
        tracing::warn!(
            reason = "router_remove_failed",
            "Failed to remove live LRGP session"
        );
    }
    let deleted = DeletedGameSession { session_id };
    state_arc.emit::<events::GameSessionDeleted>(&deleted);
    Ok(deleted)
}

/// User-driven retransmit of the active identity's most recent outbound action
/// in this session. Re-sends the same envelope (preserved on the action row)
/// rather than re-dispatching through the LRGP router — re-dispatch would be
/// rejected as `not_your_turn` because local game state already advanced.
///
/// Idempotency: at the wire level the recipient's LRGP nonce dedup
/// (`lrgp::dedup`) catches duplicates within ~10 minutes. Beyond that window
/// the chess/tictactoe app layer's move-number sequencing rejects already-
/// applied moves.
#[ratspeak_host_macros::command(contract = ratspeak_api::games::ResendLastGameAction)]
pub async fn resend_last_game_action(
    state: State<'_, Arc<AppState>>,
    args: ResendLastGameActionArgs,
) -> AppResult<GameActionResult> {
    let state_arc: Arc<AppState> = Arc::clone(&state);
    let _game_transaction = Arc::new(state_arc.lrgp_transaction.clone().lock_owned().await);
    let activity_origin = state_arc.activity_request_fence();
    let session_id = sanitize_text(&args.session_id, 128);
    let delivery_pref =
        crate::commands::messaging::parse_delivery_preference(args.delivery_method.as_deref())?;
    if session_id.is_empty() {
        return Err(AppError::bad_request("session_id required"));
    }
    crate::commands::messaging::validate_delivery_preference(&state_arc, delivery_pref)?;
    let identity_id = active_lxmf_hash(&state_arc);

    let sid = session_id.clone();
    let iid = identity_id.clone();
    let (session, envelope_mp) = db::spawn_db_with_lease(
        state_arc.db.clone(),
        Arc::clone(&_game_transaction),
        move |p| {
            let session = db::get_game_session(&p, &sid, &iid);
            let env = db::get_last_outbound_envelope_for_session(&p, &sid, &iid);
            (session, env)
        },
    )
    .await
    .map_err(|_| AppError::internal("resend_last_game_action db task panicked"))?;

    let session = session.ok_or_else(|| AppError::not_found("session not found"))?;
    let envelope_mp = envelope_mp
        .ok_or_else(|| AppError::not_found("no outbound envelope persisted for this session"))?;

    let app_version = u32::try_from(session.app_version).unwrap_or(1);
    let dest_hash = session.contact_hash;
    let app_id = session.app_id;
    if !validate_hex(&dest_hash, 32, 32) || app_id.is_empty() {
        return Err(AppError::internal(
            "session row missing contact_hash or app_id",
        ));
    }

    let envelope = lrgp::protocol::unpack_from_bytes(&envelope_mp)
        .map_err(|e| AppError::internal(format!("envelope unpack: {e}")))?;
    let command = lrgp::protocol::value_as_str(envelope.get("c").unwrap_or(&rmpv::Value::Nil))
        .unwrap_or("")
        .to_string();
    let lrgp_fields = lrgp::protocol::pack_lxmf_fields(&envelope)
        .map_err(|e| AppError::internal(format!("envelope field packing: {e}")))?;
    let fallback_text = format!("[LRGP {}] {}", app_id, command);

    let _ =
        crate::commands::shared::hydrate_contact_identity_for_send(&state_arc, &dest_hash).await;
    crate::commands::messaging::ensure_propagation_ready_for_send(
        &state_arc,
        &dest_hash,
        delivery_pref,
        ratspeak_runtime::lxmf::DeliveryProfile::Lrgp,
        None,
        crate::commands::messaging::InboxSend::Unstored,
    )
    .await?;

    let st: Arc<AppState> = Arc::clone(&state_arc);
    let dh = dest_hash.clone();
    let iid_for_send = identity_id.clone();
    let msg_id: Option<String> = tokio::task::spawn_blocking({
        let game_transaction = Arc::clone(&_game_transaction);
        move || {
            let _game_transaction = game_transaction;
            if let Ok(mut lxmf) = st.lxmf.lock() {
                lxmf.as_mut().and_then(|mgr| {
                    mgr.send_message_with_lrgp_fields_preference(
                        &dh,
                        &fallback_text,
                        &lrgp_fields,
                        &st.db,
                        &iid_for_send,
                        delivery_pref,
                    )
                })
            } else {
                None
            }
        }
    })
    .await
    .unwrap_or(None);

    match msg_id {
        Some(id) => {
            crate::commands::messaging::schedule_announce_after_user_send_from_origin(
                &state_arc,
                &dest_hash,
                activity_origin,
            );
            track_sent_game_action(
                &state_arc,
                activity_origin,
                &id,
                crate::state::LrgpMsgMeta {
                    session_id: session_id.clone(),
                    identity_id: identity_id.clone(),
                    contact_hash: dest_hash.clone(),
                    app_id: app_id.clone(),
                    command: command.clone(),
                    sent_at: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs_f64(),
                },
            );
            state_arc.lxmf_notify.notify_one();
            if let Some(session_state) = state_arc.lrgp_router.with_app(&app_id, |app| {
                app.get_session_state(&session_id, &identity_id)
            }) {
                crate::commands::shared::save_session_from_state(
                    &state_arc,
                    Arc::clone(&_game_transaction),
                    SessionStateSave {
                        session_id: &session_id,
                        identity_id: &identity_id,
                        app_id: &app_id,
                        app_version,
                        contact_hash: &dest_hash,
                        session_state: &session_state,
                        delivery_state: Some("sending"),
                    },
                )
                .await;
            }
            emit_game_sessions(&state_arc, &identity_id, Some(&dest_hash)).await;
            let payload = game_action_result(true, &session_id, &command, Some(&id), None);
            state_arc.emit::<events::GameActionResult>(&payload);
            Ok(payload)
        }
        None => {
            let payload =
                game_action_result(false, &session_id, &command, None, Some("send_failed"));
            state_arc.emit::<events::GameActionResult>(&payload);
            Ok(payload)
        }
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::games::GetAvailableGames)]
pub async fn get_available_games(state: State<'_, Arc<AppState>>) -> AppResult<Vec<GameManifest>> {
    Ok(state
        .lrgp_router
        .list_apps()
        .iter()
        .map(game_manifest)
        .collect())
}
