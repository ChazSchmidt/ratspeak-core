//! Your devices and Share this device. Ratspeak Core's alone: none are the
//! messenger's, and the replies holding a pairing secret or a login code are
//! secret replies.

use std::sync::Arc;

use ratspeak_api::Secret;
use ratspeak_api::bridge::{
    BridgeDevicePairingStarted, BridgePageAddress, BridgePairingCode, BridgeStatus,
};
use ratspeak_api::network::{WayKind, WayState};
use ratspeak_runtime::bridge::{
    self, BridgeError, HostAction, HostFuture, HostRefusal, PageHost, PageSnapshot,
};
use serde_json::{Value, json};

use crate::State;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

fn error(error: BridgeError) -> AppError {
    match error {
        BridgeError::Unavailable(message) => AppError::forbidden(message),
        BridgeError::Invalid(message) => AppError::bad_request(message),
        BridgeError::NotFound(message) => AppError::not_found(message),
        BridgeError::Unreachable(message) => AppError::service_unavailable(message),
        BridgeError::Storage => AppError::database_unavailable(error.to_string()),
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::GetBridge)]
pub async fn api_bridge(state: State<'_, Arc<AppState>>) -> AppResult<BridgeStatus> {
    Ok(state.bridge.status(&**state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::SetBridgeShare)]
pub async fn set_bridge_share(
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> AppResult<BridgeStatus> {
    bridge::set_share(&state, enabled).await.map_err(error)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::OpenBridgePairing)]
pub async fn open_bridge_pairing(
    state: State<'_, Arc<AppState>>,
    minutes: Option<u32>,
    approve_automatically: Option<bool>,
) -> AppResult<BridgePairingCode> {
    let opened = bridge::open_pairing(&state, minutes, approve_automatically.unwrap_or(false))
        .await
        .map_err(error)?;
    let svg = qrcode::QrCode::new(opened.text.to_ascii_uppercase().as_bytes())
        .map(|qr| {
            qr.render::<qrcode::render::svg::Color>()
                .min_dimensions(220, 220)
                .build()
        })
        .map_err(|_| AppError::internal("The pairing code could not be drawn"))?;
    Ok(BridgePairingCode {
        text: Secret::new(opened.text),
        svg: Secret::new(svg),
        expires_in_seconds: opened.expires_in_seconds,
        approve_automatically: opened.approve_automatically,
    })
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::CloseBridgePairing)]
pub async fn close_bridge_pairing(state: State<'_, Arc<AppState>>) -> AppResult<BridgeStatus> {
    bridge::close_pairing(&state).await.map_err(error)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::AnswerBridgePairing)]
pub async fn answer_bridge_pairing(
    state: State<'_, Arc<AppState>>,
    request_id: String,
    approve: bool,
) -> AppResult<BridgeStatus> {
    bridge::answer_pairing(&state, &request_id, approve)
        .await
        .map_err(error)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::RemoveBridgePhone)]
pub async fn remove_bridge_phone(
    state: State<'_, Arc<AppState>>,
    phone_id: String,
) -> AppResult<BridgeStatus> {
    bridge::remove_phone(&state, &phone_id).await.map_err(error)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::SetBridgePhoneAccess)]
pub async fn set_bridge_phone_access(
    state: State<'_, Arc<AppState>>,
    phone_id: String,
    can_change: bool,
) -> AppResult<BridgeStatus> {
    bridge::set_phone_access(&state, &phone_id, can_change)
        .await
        .map_err(error)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::PairBridgeDevice)]
pub async fn pair_bridge_device(
    state: State<'_, Arc<AppState>>,
    qr: Secret,
    phone_name: Option<String>,
) -> AppResult<BridgeDevicePairingStarted> {
    let (request_id, comparison_code) =
        bridge::pair_device(&state, qr.expose(), phone_name.as_deref())
            .await
            .map_err(error)?;
    Ok(BridgeDevicePairingStarted {
        request_id,
        comparison_code,
    })
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::CancelBridgePairing)]
pub async fn cancel_bridge_pairing(
    state: State<'_, Arc<AppState>>,
    request_id: String,
) -> AppResult<BridgeStatus> {
    bridge::cancel_pairing(&state, &request_id)
        .await
        .map_err(error)?;
    Ok(state.bridge.status(&**state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::RenameBridgeDevice)]
pub async fn rename_bridge_device(
    state: State<'_, Arc<AppState>>,
    device_id: String,
    name: String,
) -> AppResult<BridgeStatus> {
    bridge::rename_device(&state, &device_id, &name)
        .await
        .map_err(error)?;
    Ok(state.bridge.status(&**state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::RemoveBridgeDevice)]
pub async fn remove_bridge_device(
    state: State<'_, Arc<AppState>>,
    device_id: String,
) -> AppResult<BridgeStatus> {
    bridge::remove_device(&state, &device_id)
        .await
        .map_err(error)?;
    Ok(state.bridge.status(&**state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::bridge::BridgePageLogin)]
pub async fn bridge_page_login(
    state: State<'_, Arc<AppState>>,
    device_id: String,
) -> AppResult<BridgePageAddress> {
    let url = bridge::page_login(&state, &device_id)
        .await
        .map_err(error)?;
    Ok(BridgePageAddress {
        url: Secret::new(url),
    })
}

/// The device page's actions, through the same commands Ratspeak Core's own buttons call.
pub(crate) struct PageActions {
    state: std::sync::Weak<AppState>,
}

impl PageActions {
    pub(crate) fn new(state: &Arc<AppState>) -> Self {
        Self {
            state: Arc::downgrade(state),
        }
    }
}

/// How long a restart from the page waits, so the page it redirects to loads first.
const RESTART_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);

impl PageHost for PageActions {
    fn snapshot(&self) -> HostFuture<PageSnapshot> {
        let state = self.state.upgrade();
        Box::pin(async move {
            let Some(state) = state else {
                return PageSnapshot::default();
            };
            let (status, servers) = crate::commands::network_status::connections(&state).await;
            PageSnapshot { status, servers }
        })
    }

    fn act(&self, action: HostAction) -> HostFuture<Result<(), HostRefusal>> {
        let state = self.state.upgrade();
        Box::pin(async move {
            let Some(state) = state else {
                return Err(HostRefusal::Busy);
            };
            if crate::server::page_action_refused(&state) {
                return Err(HostRefusal::Busy);
            }
            let call = |name: &'static str, args: Value| {
                let state = Arc::clone(&state);
                async move {
                    crate::dispatch::dispatch(state, name, args)
                        .await
                        .map_err(|error| {
                            tracing::warn!(
                                call = name,
                                code = %error.code,
                                "a device page action failed"
                            );
                            HostRefusal::Failed
                        })
                }
            };
            let lifecycle = |name: &str, iface_type: &str| json!({ "args": { "name": name, "iface_type": iface_type, "off": false } });
            match action {
                HostAction::Announce => {
                    let reply = call("trigger_announce", json!({})).await?;
                    match reply {
                        crate::dispatch::Reply::Json(value) if value["success"] == true => {}
                        _ => return Err(HostRefusal::Failed),
                    }
                }
                HostAction::Pause { name, iface_type } => {
                    call("pause_interface", lifecycle(&name, &iface_type)).await?;
                }
                HostAction::Resume { name, iface_type } => {
                    call("resume_interface", lifecycle(&name, &iface_type)).await?;
                }
                HostAction::Reconnect { name, iface_type } => {
                    // Resume waits for the pause to finish: both hold the interface lock.
                    call("pause_interface", lifecycle(&name, &iface_type)).await?;
                    call("resume_interface", lifecycle(&name, &iface_type)).await?;
                }
                // The switches do what Ratspeak's own do (the kit's `netCommands`): a paused one
                // resumes, and Bluetooth Peer keeps its Stay on for choice.
                HostAction::LocalNetwork(on) => {
                    let status = crate::commands::network_status::network_status(&state).await;
                    let items: Vec<_> = status
                        .ways
                        .iter()
                        .filter(|way| way.kind == WayKind::Local)
                        .flat_map(|way| way.items.clone())
                        .collect();
                    let paused: Vec<_> = items
                        .iter()
                        .filter(|item| item.state == WayState::Paused)
                        .collect();
                    if on && !paused.is_empty() {
                        for item in paused {
                            call("resume_interface", lifecycle(&item.id, &item.iface_type)).await?;
                        }
                    } else if on {
                        call("enable_auto_interface", json!({})).await?;
                    } else {
                        let name = items.first().map(|item| item.id.clone());
                        call("disable_auto_interface", json!({ "name": name })).await?;
                    }
                }
                HostAction::BluetoothPeer(true) => {
                    let status = crate::commands::network_status::network_status(&state).await;
                    if status.ble.paused {
                        call("resume_interface", lifecycle("Bluetooth Peer", "ble_peer")).await?;
                    } else {
                        let duration = status.ble.duration;
                        call(
                            "enable_ble_peer_interface",
                            json!({ "args": { "duration": duration } }),
                        )
                        .await?;
                    }
                }
                HostAction::BluetoothPeer(false) => {
                    call("disable_ble_peer_interface", json!({})).await?;
                }
                HostAction::RestartNetwork => {
                    // Its own task: the restart stops the page that asked for it.
                    tokio::spawn(async move {
                        tokio::time::sleep(RESTART_DELAY).await;
                        match ratspeak_runtime::restart_rns_lxmf(Arc::clone(&state)).await {
                            Ok(()) => {
                                crate::commands::ble::restore_ble_peer_if_requested(state).await
                            }
                            Err(_) => {
                                tracing::error!(
                                    reason = "page_restart_failed",
                                    "the network did not restart from the device page"
                                );
                            }
                        }
                    });
                }
            }
            Ok(())
        })
    }
}
