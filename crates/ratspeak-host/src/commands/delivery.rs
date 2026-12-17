//! Delivery details: how one of the active identity's own sent messages is
//! getting on, read from its outbox row, the router and the routes, so it
//! answers with Activity off.

use std::sync::Arc;

use ratspeak_api::messaging::{DeliveryBlock, DeliveryNetwork, DeliveryRoute, MessageDelivery};
use ratspeak_api::network::{NetworkStatus, WayKind, WayState};

use crate::State;
use crate::error::{AppError, AppResult};
use crate::helpers::{active_identity_id, validate_hex};
use crate::state::AppState;

#[ratspeak_host_macros::command(contract = ratspeak_api::messaging::GetMessageDelivery)]
pub async fn api_message_delivery(
    state: State<'_, Arc<AppState>>,
    msg_id: String,
) -> AppResult<MessageDelivery> {
    let identity_id = active_identity_id(&state);
    if identity_id.is_empty() {
        return Err(AppError::conflict("no active identity"));
    }
    if !validate_hex(&msg_id, 64, 64) {
        return Err(AppError::bad_request("Invalid message id"));
    }
    let (id, msg) = (identity_id.clone(), msg_id.clone());
    let (sent, facts) = crate::db::spawn_db(state.db.clone(), move |pool| {
        (
            crate::db::sent_message(&pool, &id, &msg),
            crate::db::delivery_facts(&pool, &id, &msg),
        )
    })
    .await
    .map_err(|_| AppError::internal("delivery read failed"))?;
    // Another identity's message, or one received, is not this one's to read.
    let Some(sent) = sent else {
        return Err(AppError::not_found("No such message of yours"));
    };

    let hash: Option<[u8; 32]> = hex::decode(&msg_id)
        .ok()
        .and_then(|bytes| bytes.try_into().ok());
    let destination: Option<[u8; 16]> = hex::decode(&sent.destination)
        .ok()
        .and_then(|bytes| bytes.try_into().ok());
    let (live, path) = state
        .lxmf
        .lock()
        .ok()
        .and_then(|lxmf| {
            lxmf.as_ref()
                .filter(|mgr| mgr.identity_hash == identity_id)
                .map(|mgr| {
                    (
                        hash.and_then(|hash| mgr.live_delivery(&hash)),
                        destination.and_then(|destination| mgr.path_to(&destination)),
                    )
                })
        })
        .unwrap_or_default();

    let status = crate::commands::network_status::network_status(&state).await;
    let route = match path {
        Some((interface, hops)) => DeliveryRoute {
            kind: status
                .interface_types
                .get(&interface)
                .and_then(|iface_type| way_kind(iface_type)),
            interface_name: Some(interface),
            hops: Some(u32::from(hops)),
            direct: Some(hops <= 1),
        },
        None => DeliveryRoute::default(),
    };
    let now = crate::commands::shared::unix_now() as f64;
    let waiting = sent.state == "waiting";
    Ok(MessageDelivery {
        msg_id,
        method: live
            .as_ref()
            .map(|live| live.method.to_owned())
            .or(sent.delivery_method),
        attempts: live
            .as_ref()
            .map_or(0, |live| live.attempts)
            .max(facts.attempts),
        last_error_code: facts.last_error,
        last_try_at: facts.last_try_at.or(sent.last_auto_at),
        next_try_at: live
            .as_ref()
            .map(|live| live.next_attempt)
            .filter(|at| *at > now),
        gives_up_at: waiting
            .then(|| {
                sent.queued_at
                    .map(|queued| queued + ratspeak_common::delivery::policy::WAIT_LIMIT_SECS)
            })
            .flatten(),
        sent_at: facts.sent_at,
        delivered_at: facts.delivered_at,
        rtt_ms: sent.rtt_ms,
        progress: None,
        route,
        inbox_name: None,
        network: network(&status),
        state: sent.state,
    })
}

fn way_kind(iface_type: &str) -> Option<WayKind> {
    match iface_type {
        "tcp_client" | "backbone_client" | "tcp_server" | "backbone_server" => Some(WayKind::Tcp),
        "auto" => Some(WayKind::Local),
        "rnode" => Some(WayKind::Lora),
        "ble_peer" => Some(WayKind::Ble),
        _ => None,
    }
}

/// Whether anything can send now, and if not the one thing to fix.
fn network(status: &NetworkStatus) -> DeliveryNetwork {
    if status.connected {
        return DeliveryNetwork {
            can_send: true,
            reason: None,
        };
    }
    let items = || status.ways.iter().flat_map(|way| way.items.iter());
    let configured = status
        .ways
        .iter()
        .any(|way| matches!(way.kind, WayKind::Tcp | WayKind::Lora) && !way.items.is_empty());
    let reason = if status.paused_all {
        DeliveryBlock::Paused
    } else if items().any(|item| item.state != WayState::Off) {
        DeliveryBlock::NoneUp
    } else if configured {
        DeliveryBlock::Off
    } else {
        DeliveryBlock::NotConnected
    };
    DeliveryNetwork {
        can_send: false,
        reason: Some(reason),
    }
}
