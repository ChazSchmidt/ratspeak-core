//! Network commands: announces, propagation, blackhole, path lookups and
//! the announce trigger.

use std::sync::Arc;

use crate::State;
use ratspeak_api::Ack;
use ratspeak_api::events;
use ratspeak_api::interfaces::{HubInterfaces, InterfacePrivateOptions};
use ratspeak_api::network::{
    AnnounceAccepted, AnnounceDisposition, AnnounceOutcome, AnnounceReceived, AnnounceRefusal,
    Blocklist, PropagationHostingArgs, PropagationNode, PropagationRecovery,
    PropagationRecoveryArgs, PropagationStatus, RefreshOutcome, StampSettingsArgs, SyncOutcome,
};

use crate::error::{AppError, AppResult};
use crate::helpers::{active_identity_id, sanitize_text, validate_hex};
use crate::state::AppState;
use ratspeak_runtime::activity::producer;
use ratspeak_runtime::stamp_costs;

#[ratspeak_host_macros::command(contract = ratspeak_api::network::GetAnnounces)]
pub async fn api_announces(state: State<'_, Arc<AppState>>) -> AppResult<Vec<AnnounceReceived>> {
    Ok(state
        .announce_history
        .read()
        .map(|a| a.values().cloned().collect())
        .unwrap_or_default())
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::GetPropagation)]
pub async fn api_propagation(state: State<'_, Arc<AppState>>) -> AppResult<PropagationStatus> {
    Ok(crate::propagation::get_status_payload(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::SetPropagationHosting)]
pub async fn set_propagation_hosting(
    state: State<'_, Arc<AppState>>,
    args: PropagationHostingArgs,
) -> AppResult<PropagationStatus> {
    if args.enabled {
        state
            .profile()
            .require(ratspeak_runtime::profile::Feature::PropagationHosting)
            .map_err(AppError::bad_request)?;
    }
    let activity_origin = state.activity_request_fence();
    let requested = args
        .stamp_cost_exact
        .or(args.stamp_cost.map(f64::from))
        .unwrap_or_else(|| {
            state
                .propagation_node_stamp_cost
                .load(std::sync::atomic::Ordering::Relaxed)
        });
    let cost = stamp_costs::hosted_cost(requested)
        .ok_or_else(|| AppError::bad_request("stamp cost must be a finite number"))?;
    let flex = match args.stamp_flex {
        Some(flex) => stamp_costs::hosted_flex(flex)
            .ok_or_else(|| AppError::bad_request("stamp tolerance must be a finite number"))?,
        None => state
            .propagation_stamp_flex
            .load(std::sync::atomic::Ordering::Relaxed),
    };

    state
        .propagation_node_hosting_enabled
        .store(args.enabled, std::sync::atomic::Ordering::Relaxed);
    state
        .propagation_node_stamp_cost
        .store(cost, std::sync::atomic::Ordering::Relaxed);
    state
        .propagation_stamp_flex
        .store(flex, std::sync::atomic::Ordering::Relaxed);

    let db = state.db.clone();
    let enabled = args.enabled;
    crate::db::spawn_db(db, move |p| {
        crate::db::set_setting(
            &p,
            "propagation_node_hosting_enabled",
            if enabled { "1" } else { "0" },
        );
        crate::db::set_setting(
            &p,
            stamp_costs::HOSTED_COST_KEY,
            &stamp_costs::to_setting(cost),
        );
        crate::db::set_setting(
            &p,
            stamp_costs::HOSTED_FLEX_KEY,
            &stamp_costs::to_setting(flex),
        );
    })
    .await
    .map_err(|_| AppError::internal("set_propagation_hosting db task panicked"))?;

    if args.enabled && !state.propagation_host_ready() {
        ratspeak_runtime::restart_rns_lxmf(Arc::clone(&state))
            .await
            .map_err(|_| AppError::internal("propagation hosting could not restart safely"))?;
    }

    if let Ok(mut lxmf) = state.lxmf.lock()
        && let Some(mgr) = lxmf.as_mut()
    {
        crate::apply_lxmf_settings_from_state(&state, mgr);
    }
    if let Ok(slot) = state.propagation_node.lock()
        && let Some(node) = slot.as_ref()
        && let Ok(mut node) = node.lock()
    {
        node.set_min_stamp_cost(state.propagation_min_accepted_stamp_cost());
    }

    state.bump_announce_content_revision();
    crate::send_typed_announce_from_origin(
        &state,
        crate::announce::AnnounceOrigin::PropagationChanged,
        activity_origin,
    )
    .await;
    crate::propagation::emit_propagation_update(&state);
    Ok(crate::propagation::get_status_payload(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::RecoverPropagationHost)]
pub async fn recover_propagation_host(
    state: State<'_, Arc<AppState>>,
    args: PropagationRecoveryArgs,
) -> AppResult<PropagationRecovery> {
    if !validate_hex(&args.identity, 32, 32) {
        return Err(AppError::bad_request("Invalid identity"));
    }
    let recovery = match (args.manifest_path, args.approved_manifest_sha256) {
        (None, None) => None,
        (Some(path), Some(digest)) => {
            if !validate_hex(&digest, 64, 64) {
                return Err(AppError::bad_request("Invalid manifest digest"));
            }
            if path.len() > 4096 || !std::path::Path::new(&path).is_absolute() {
                return Err(AppError::bad_request(
                    "Recovery manifest needs an absolute local path",
                ));
            }
            let digest: [u8; 32] = hex::decode(digest)
                .map_err(|_| AppError::bad_request("Invalid manifest digest"))?
                .try_into()
                .map_err(|_| AppError::bad_request("Invalid manifest digest"))?;
            Some((std::path::PathBuf::from(path), digest))
        }
        _ => {
            return Err(AppError::bad_request(
                "Trusted recovery requires both its manifest and approved SHA-256 digest",
            ));
        }
    };
    ratspeak_runtime::propagation_recovery::recover_host(
        Arc::clone(&state),
        args.identity,
        args.supervisor_writers_stopped,
        recovery,
    )
    .await
    .map_err(AppError::bad_request)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::RetryDeferredPropagation)]
pub async fn retry_deferred_propagation(state: State<'_, Arc<AppState>>) -> AppResult<Ack> {
    ratspeak_runtime::propagation_recovery::retry_deferred_downloads(Arc::clone(&state))
        .await
        .map_err(AppError::bad_request)?;
    Ok(Ack { ok: true })
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::SetStampSettings)]
pub async fn set_stamp_settings(
    state: State<'_, Arc<AppState>>,
    args: StampSettingsArgs,
) -> AppResult<PropagationStatus> {
    let activity_origin = state.activity_request_fence();
    let cost = args
        .required_cost_exact
        .or(args.required_cost.map(f64::from))
        .unwrap_or(if args.enforce { 8.0 } else { 0.0 });
    let cost = stamp_costs::inbound_cost(cost).ok_or_else(|| {
        AppError::bad_request(format!(
            "stamp cost must be 0..{}",
            lxmf_core::stamper::STAMP_COST_CAP
        ))
    })?;

    state
        .enforce_stamps
        .store(args.enforce, std::sync::atomic::Ordering::Relaxed);
    state
        .required_stamp_cost
        .store(cost, std::sync::atomic::Ordering::Relaxed);

    let db = state.db.clone();
    let enforce = args.enforce;
    crate::db::spawn_db(db, move |p| {
        crate::db::set_setting(&p, "enforce_stamps", if enforce { "1" } else { "0" });
        crate::db::set_setting(
            &p,
            stamp_costs::INBOUND_COST_KEY,
            &stamp_costs::to_setting(cost),
        );
    })
    .await
    .map_err(|_| AppError::internal("set_stamp_settings db task panicked"))?;

    if let Ok(mut lxmf) = state.lxmf.lock()
        && let Some(mgr) = lxmf.as_mut()
    {
        crate::apply_lxmf_settings_from_state(&state, mgr);
    }

    state.bump_announce_content_revision();
    crate::send_typed_announce_from_origin(
        &state,
        crate::announce::AnnounceOrigin::ProfileChanged,
        activity_origin,
    )
    .await;
    let payload = crate::propagation::get_status_payload(&state);
    state.emit::<events::PropagationUpdate>(&payload);
    Ok(payload)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::ListPropagationNodes)]
pub async fn api_propagation_nodes(
    state: State<'_, Arc<AppState>>,
) -> AppResult<Vec<PropagationNode>> {
    state.trim_propagation_nodes();
    let static_set = crate::static_nodes::hash_set();
    Ok(state
        .discovered_propagation_nodes
        .lock()
        .map(|registry| {
            registry
                .values()
                .map(|node| PropagationNode {
                    is_static: ratspeak_common::hex_to_array16(&node.hash)
                        .is_some_and(|hash| static_set.contains(&hash)),
                    ..node.clone()
                })
                .collect()
        })
        .unwrap_or_default())
}

/// 10s throttle. Returns `{ kind: "throttled" | "offline" | "sent", count? }`.
#[ratspeak_host_macros::command(contract = ratspeak_api::network::RefreshPropagationNodes)]
pub async fn refresh_propagation_nodes(
    state: State<'_, Arc<AppState>>,
) -> AppResult<RefreshOutcome> {
    Ok(crate::propagation::refresh_paths(&state, false).await)
}

/// `favor_static` only applies when mode = "auto".
#[ratspeak_host_macros::command(contract = ratspeak_api::network::SetPropagationMode)]
pub async fn set_propagation_mode(
    state: State<'_, Arc<AppState>>,
    mode: String,
    favor_static: Option<bool>,
) -> AppResult<PropagationStatus> {
    use crate::propagation::{self, PropagationMode};

    let parsed = PropagationMode::parse(mode.trim())
        .ok_or_else(|| AppError::bad_request("mode must be off | auto | manual"))?;
    let st: Arc<AppState> = Arc::clone(&state);
    let prev_mode = propagation::read_settings(&st).0;
    let (mode_now, favor_now) = propagation::persist_settings(&st, parsed, favor_static).await;

    match parsed {
        PropagationMode::Off => {
            // Immediate client disable: active inbox sync state is dropped;
            // the stored node hash remains dormant for later Auto/Manual use.
            let st_for_off = st.clone();
            let identity_id = crate::helpers::active_identity_id(&st);
            tokio::task::spawn_blocking(move || {
                if let Ok(mut lxmf) = st_for_off.lxmf.lock()
                    && let Some(mgr) = lxmf.as_mut()
                {
                    mgr.enable_propagation(false, &st_for_off.db, &identity_id);
                }
            })
            .await
            .map_err(|_| AppError::internal("set_propagation_mode(off) panicked"))?;
            if let Ok(mut slot) = st.auto_active_node.write() {
                *slot = None;
            }
        }
        PropagationMode::Auto => {
            let st_for_on = st.clone();
            let identity_id = crate::helpers::active_identity_id(&st);
            tokio::task::spawn_blocking(move || {
                if let Ok(mut lxmf) = st_for_on.lxmf.lock()
                    && let Some(mgr) = lxmf.as_mut()
                {
                    mgr.enable_propagation(true, &st_for_on.db, &identity_id);
                }
            })
            .await
            .map_err(|_| AppError::internal("set_propagation_mode(auto) panicked"))?;

            if let Some(winner) = propagation::auto_select_node(&st) {
                propagation::apply_auto_selection(&st, winner).await;
            } else {
                propagation::clear_auto_selection(&st).await;
            }

            // Kick path requests on Auto entry / favor_static toggle.
            let was_already_auto = prev_mode == PropagationMode::Auto;
            let bundle_present = !crate::static_nodes::load().is_empty();
            let needs_kick =
                (!was_already_auto || favor_static.is_some()) && bundle_present && favor_now;
            if needs_kick {
                let _ = propagation::refresh_paths(&st, true).await;
            }
        }
        PropagationMode::Manual => {
            // Re-apply DB-stored hash; (re)creates the propagation client.
            let identity = crate::helpers::active_identity_row(&st);
            let stored_hash = identity
                .as_ref()
                .map(|id| id.propagation_node.clone())
                .unwrap_or_default();
            let identity_id = identity.map(|id| id.hash.clone()).unwrap_or_default();
            let st_for_man = st.clone();
            let stored = stored_hash.clone();
            tokio::task::spawn_blocking(move || {
                if let Ok(mut lxmf) = st_for_man.lxmf.lock()
                    && let Some(mgr) = lxmf.as_mut()
                {
                    mgr.enable_propagation(true, &st_for_man.db, &identity_id);
                    if !stored.is_empty() && validate_hex(&stored, 32, 32) {
                        mgr.set_propagation_node(Some(&stored), &st_for_man.db, &identity_id);
                    } else {
                        mgr.set_runtime_propagation_node(None);
                    }
                }
            })
            .await
            .map_err(|_| AppError::internal("set_propagation_mode(manual) panicked"))?;
            if let Ok(mut slot) = st.auto_active_node.write() {
                *slot = None;
            }
            if !stored_hash.is_empty() && validate_hex(&stored_hash, 32, 32) {
                let bytes = hex::decode(&stored_hash)
                    .map_err(|_| AppError::bad_request("Offline Inbox address must be hex"))?;
                let mut node = [0u8; 16];
                node.copy_from_slice(&bytes);
                propagation::request_relay_path(&st, node).await;
            }
        }
    }

    propagation::emit_propagation_update(&st);
    let _ = (mode_now, favor_now);
    Ok(propagation::get_status_payload(&st))
}

/// Recent byte counters, so a traffic graph opens full.
#[ratspeak_host_macros::command(contract = ratspeak_api::network::GetTrafficHistory)]
pub async fn api_traffic_history(
    state: State<'_, Arc<AppState>>,
) -> AppResult<ratspeak_api::network::TrafficHistory> {
    Ok(state.traffic_history())
}

#[ratspeak_host_macros::command(contract = ratspeak_api::interfaces::GetHubInterfaces)]
pub async fn api_hub_interfaces(state: State<'_, Arc<AppState>>) -> AppResult<HubInterfaces> {
    let config_dir = crate::commands::shared::active_rns_config_dir(&state);
    let ifaces = crate::rns_config::get_all_interfaces(&config_dir);
    Ok(crate::commands::shared::hub_interfaces_payload(
        &state, &ifaces,
    ))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::interfaces::GetInterfacePrivateOptions)]
pub async fn api_interface_private_options(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> AppResult<InterfacePrivateOptions> {
    crate::commands::shared::interface_private_options(&state, &name)
}

/// Empty if the transport is unreachable.
#[ratspeak_host_macros::command(contract = ratspeak_api::network::ListBlackholes)]
pub async fn api_network_blackhole(state: State<'_, Arc<AppState>>) -> AppResult<Blocklist> {
    Ok(Blocklist {
        entries: crate::commands::shared::snapshot_blackhole(&state)
            .await
            .unwrap_or_default(),
    })
}

async fn query_interface_stats(
    tx: &tokio::sync::mpsc::Sender<rns_transport::messages::TransportMessage>,
) -> Option<Vec<rns_transport::messages::InterfaceStatRpcEntry>> {
    let (resp_tx, resp_rx) = tokio::sync::oneshot::channel();
    if tx
        .send(rns_transport::messages::TransportMessage::Rpc {
            query: rns_transport::messages::TransportQuery::GetInterfaceStats,
            response_tx: resp_tx,
        })
        .await
        .is_err()
    {
        return None;
    }

    match resp_rx.await {
        Ok(rns_transport::messages::TransportQueryResponse::InterfaceStats(entries)) => {
            Some(entries)
        }
        _ => None,
    }
}

pub(crate) async fn emit_ingress_diagnostics_snapshot(
    state: &Arc<AppState>,
    expected_fence: crate::state::ActivityRequestFence,
) {
    let transport_tx = state
        .rns
        .read()
        .ok()
        .and_then(|r| r.as_ref().map(|mgr| mgr.handle.transport_tx.clone()));
    let Some(tx) = transport_tx else {
        return;
    };
    let Some(entries) = query_interface_stats(&tx).await else {
        return;
    };
    // The transport query may complete after an identity switch. Serialize the
    // Activity records with the switch boundary and reject the stale snapshot
    // rather than publishing old-identity interface data afterward.
    let _identity_lifecycle = state.identity_switch_lock.lock_routine().await;
    let _activity_control = state.activity_control_lock.lock().await;
    if !state.is_current_activity_origin_fence(expected_fence) {
        return;
    }
    // A new capture opens with the pacing spells already under way.
    for name in ratspeak_runtime::announce_pacing::pacing_connections(&entries) {
        state.activity.record_event_fenced(
            || state.is_current_activity_origin_fence(expected_fence),
            || {
                Ok(producer::rns_announce_activity(
                    producer::RnsAnnounceActivity {
                        transition: producer::RnsAnnounceTransition::IngressBurstStarted {
                            connection: producer::ConnectionName::new(name).ok(),
                        },
                        interface: None,
                    },
                ))
            },
        );
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::SetPropagationNode)]
pub async fn set_propagation_node(
    state: State<'_, Arc<AppState>>,
    hash: String,
) -> AppResult<PropagationStatus> {
    let dest_hash = sanitize_text(&hash, 128);
    let identity_id = active_identity_id(&state);
    if !dest_hash.is_empty() && !validate_hex(&dest_hash, 32, 32) {
        return Err(AppError::bad_request(
            "Offline Inbox address must be 32 hex characters",
        ));
    }
    let runtime_node = if dest_hash.is_empty() {
        None
    } else {
        let bytes = hex::decode(&dest_hash)
            .map_err(|_| AppError::bad_request("Offline Inbox address must be hex"))?;
        let mut node = [0u8; 16];
        node.copy_from_slice(&bytes);
        Some(node)
    };
    let mode = crate::propagation::read_settings(&state).0;

    let db = state.db.clone();
    let dh_for_db = dest_hash.clone();
    let id_for_db = identity_id.clone();
    crate::db::spawn_db(db, move |p| {
        crate::db::set_identity_propagation_node(&p, &id_for_db, &dh_for_db)
    })
    .await
    .map_err(|_| AppError::internal("set_propagation_node db task panicked"))?
    .map_err(|e| AppError::internal(format!("Couldn't save the Offline Inbox: {e}")))?;

    let st: Arc<AppState> = Arc::clone(&state);
    if mode == crate::propagation::PropagationMode::Manual {
        let path_request_node = runtime_node;
        tokio::task::spawn_blocking(move || {
            if let Ok(mut lxmf) = st.lxmf.lock()
                && let Some(mgr) = lxmf.as_mut()
            {
                mgr.set_runtime_propagation_node(runtime_node);
            }
        })
        .await
        .map_err(|_| AppError::internal("set_propagation_node task panicked"))?;
        if let Ok(mut slot) = state.auto_active_node.write() {
            *slot = None;
        }
        if let Some(node) = path_request_node {
            crate::propagation::request_relay_path(&state, node).await;
        }
    }

    crate::propagation::emit_propagation_update(&state);
    Ok(crate::propagation::get_status_payload(&state))
}

fn sync_failed(message: &str) -> SyncOutcome {
    SyncOutcome {
        ok: false,
        success: false,
        started: false,
        downloaded: 0,
        message: message.to_string(),
        error: Some(message.to_string()),
    }
}

fn sync_accepted(started: bool, message: String) -> SyncOutcome {
    SyncOutcome {
        ok: true,
        success: true,
        started,
        downloaded: 0,
        message,
        error: None,
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::SyncPropagation)]
pub async fn sync_propagation(state: State<'_, Arc<AppState>>) -> AppResult<SyncOutcome> {
    use lxmf_core::propagation_client::PropagationClientState;

    // Off blocks new client sync starts.
    let (mode, _) = crate::propagation::read_settings(&state);
    if mode == crate::propagation::PropagationMode::Off {
        let result = sync_failed("Offline Inbox is off");
        state.emit::<events::PropagationSyncResult>(&result);
        return Ok(result);
    }

    // Run failure handler if last run failed.
    let prev_failed = state
        .lxmf
        .lock()
        .ok()
        .and_then(|lxmf| {
            lxmf.as_ref().and_then(|mgr| {
                mgr.propagation_client.as_ref().map(|client| {
                    matches!(
                        client.state(),
                        PropagationClientState::Failed | PropagationClientState::NoPath
                    )
                })
            })
        })
        .unwrap_or(false);
    if prev_failed {
        let st: Arc<AppState> = Arc::clone(&state);
        crate::propagation::handle_sync_failure(&st).await;
    }

    let readiness = crate::propagation::ensure_relay_ready_for_send(&state).await;
    let relay_ready = readiness == crate::propagation::RelayReadiness::Ready;

    let result = if let Ok(mut lxmf) = state.lxmf.lock() {
        if let Some(mgr) = lxmf.as_mut() {
            match mgr.propagation_client.as_ref().map(|client| client.state()) {
                Some(
                    PropagationClientState::Idle
                    | PropagationClientState::Complete
                    | PropagationClientState::NoPath
                    | PropagationClientState::Partial
                    | PropagationClientState::Failed,
                ) => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs_f64();
                    let started = relay_ready && mgr.start_propagation_check(now);
                    let message = if started {
                        "Offline Inbox check started"
                    } else if relay_ready {
                        "Local storage is being checked; waiting messages remain in the Offline Inbox"
                    } else {
                        "Offline Inbox path requested"
                    };
                    sync_accepted(started, message.to_string())
                }
                Some(running) => sync_accepted(
                    false,
                    format!("Offline Inbox check already in progress: {running:?}"),
                ),
                None => sync_failed("No Offline Inbox is set"),
            }
        } else {
            sync_failed("LXMF not initialized")
        }
    } else {
        sync_failed("Lock error")
    };
    state.emit::<events::PropagationSyncResult>(&result);
    crate::propagation::emit_propagation_update(&state);
    Ok(result)
}

fn announce_refused(error: AnnounceRefusal, message: Option<&str>) -> AnnounceOutcome {
    AnnounceOutcome {
        success: false,
        error: Some(error),
        message: message.map(str::to_string),
        accepted: None,
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::TriggerAnnounce)]
pub async fn trigger_announce(state: State<'_, Arc<AppState>>) -> AppResult<AnnounceOutcome> {
    let activity_fence = state.activity_request_fence();
    let rns_ready = state
        .rns
        .read()
        .ok()
        .and_then(|r| r.as_ref().map(|_| ()))
        .is_some();
    if !rns_ready {
        return Ok(announce_refused(
            AnnounceRefusal::NotReady,
            Some("Ratspeak is still starting"),
        ));
    }

    let online = crate::any_interface_online_cached(&state);
    if matches!(online, Some(false)) {
        tracing::warn!("manual announce skipped: no interfaces online");
        return Ok(announce_refused(AnnounceRefusal::NoInterfaces, None));
    }

    // This admits one intent; the presence coordinator is the sole async owner
    // of packet construction, component queueing and semantic follow-ups.
    let report = crate::send_manual_announce_from_origin(&state, activity_fence).await;

    let disposition = match report.disposition {
        crate::AnnounceSendDisposition::Queued => AnnounceDisposition::Queued,
        crate::AnnounceSendDisposition::AlreadyQueued => AnnounceDisposition::AlreadyQueued,
        crate::AnnounceSendDisposition::Deferred => AnnounceDisposition::Deferred,
        crate::AnnounceSendDisposition::Failed => {
            return Ok(announce_refused(AnnounceRefusal::Busy, None));
        }
    };
    Ok(AnnounceOutcome {
        success: true,
        error: None,
        message: None,
        accepted: Some(AnnounceAccepted {
            queued: 0,
            packets: 0,
            disposition,
            correlation_id: report.correlation_id.to_string(),
        }),
    })
}
