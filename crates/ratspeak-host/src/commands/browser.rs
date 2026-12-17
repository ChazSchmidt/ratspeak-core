//! Local administration for opt-in browser access. The IPC server restricts it
//! to the Network app and same-user CLI; remote callers cannot approve themselves.

use std::sync::Arc;

use ratspeak_api::browser::{BrowserAccessSettings, BrowserAccessStatus};
use ratspeak_runtime::browser_access::{AccessError, BrowserScope, SETTINGS_KEY};

use crate::State;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

pub(crate) fn access_error(error: AccessError) -> AppError {
    match error {
        AccessError::Invalid(message) => AppError::bad_request(message),
        AccessError::Unauthorized => AppError::unauthorized(error.to_string()),
        AccessError::Forbidden => AppError::forbidden(error.to_string()),
        AccessError::Busy => AppError::new("busy", error.to_string()),
        _ => AppError::service_unavailable(error.to_string()),
    }
}

fn unlocked_scope(state: &AppState) -> AppResult<BrowserScope> {
    state
        .browser_scope()
        .ok_or_else(|| AppError::conflict("Wait for an unlocked identity in Ratspeak Core"))
}

fn status(state: &AppState) -> BrowserAccessStatus {
    let mut status = state.browser_access.status(state.browser_scope().as_ref());
    status.available =
        cfg!(feature = "web-gateway") && !cfg!(any(target_os = "android", target_os = "ios"));
    #[cfg(feature = "web-gateway")]
    if let Some(address) = &status.address {
        status.address_qr_svg = qrcode::QrCode::new(address.as_bytes()).ok().map(|qr| {
            qr.render::<qrcode::render::svg::Color>()
                .min_dimensions(220, 220)
                .build()
        });
    }
    status
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::GetBrowserAccess)]
pub async fn api_browser_access(state: State<'_, Arc<AppState>>) -> AppResult<BrowserAccessStatus> {
    let _identity = state.identity_switch_lock.lock_routine().await;
    Ok(status(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::SetBrowserAccess)]
pub async fn set_browser_access(
    state: State<'_, Arc<AppState>>,
    settings: BrowserAccessSettings,
) -> AppResult<BrowserAccessStatus> {
    if settings.enabled
        && (!ratspeak_runtime::browser_access::OFFERED
            || !cfg!(feature = "web-gateway")
            || cfg!(any(target_os = "android", target_os = "ios")))
    {
        return Err(AppError::bad_request(
            "Browser hosting is unavailable in this build",
        ));
    }
    let _configuration = state.browser_access.configuration_lock.lock().await;
    let encoded = state
        .browser_access
        .serialize_settings(settings.clone())
        .map_err(access_error)?;
    crate::db::spawn_db(state.db.clone(), move |p| {
        crate::db::try_set_setting(&p, SETTINGS_KEY, &encoded)
    })
    .await
    .map_err(|_| AppError::internal("Browser settings database task failed"))?
    .map_err(|_| AppError::database_unavailable("Browser access settings could not be saved"))?;
    state
        .browser_access
        .apply_settings(settings)
        .map_err(access_error)?;
    let _identity = state.identity_switch_lock.lock_routine().await;
    Ok(status(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::OpenBrowserPairing)]
pub async fn open_browser_pairing(
    state: State<'_, Arc<AppState>>,
) -> AppResult<BrowserAccessStatus> {
    let _identity = state.identity_switch_lock.lock_routine().await;
    let scope = unlocked_scope(&state)?;
    state
        .browser_access
        .open_pairing(&scope)
        .map_err(access_error)?;
    Ok(status(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::ApproveBrowser)]
pub async fn approve_browser(
    state: State<'_, Arc<AppState>>,
    request_id: String,
) -> AppResult<BrowserAccessStatus> {
    let _identity = state.identity_switch_lock.lock_routine().await;
    let scope = unlocked_scope(&state)?;
    state
        .browser_access
        .approve(&scope, &request_id)
        .map_err(access_error)?;
    Ok(status(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::CloseBrowserPairing)]
pub async fn close_browser_pairing(
    state: State<'_, Arc<AppState>>,
) -> AppResult<BrowserAccessStatus> {
    state.browser_access.close_pairing();
    let _identity = state.identity_switch_lock.lock_routine().await;
    Ok(status(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::DenyBrowser)]
pub async fn deny_browser(
    state: State<'_, Arc<AppState>>,
    request_id: String,
) -> AppResult<BrowserAccessStatus> {
    state.browser_access.deny(&request_id);
    let _identity = state.identity_switch_lock.lock_routine().await;
    Ok(status(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::RevokeBrowser)]
pub async fn revoke_browser(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> AppResult<BrowserAccessStatus> {
    state.browser_access.revoke(&session_id);
    let _identity = state.identity_switch_lock.lock_routine().await;
    Ok(status(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::RenameBrowser)]
pub async fn rename_browser(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    label: String,
) -> AppResult<BrowserAccessStatus> {
    let _identity = state.identity_switch_lock.lock_routine().await;
    // Reconcile expiry and identity changes before editing the displayed grant.
    let _ = status(&state);
    state
        .browser_access
        .rename(&session_id, &label)
        .map_err(access_error)?;
    Ok(status(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::browser::RevokeAllBrowsers)]
pub async fn revoke_all_browsers(
    state: State<'_, Arc<AppState>>,
) -> AppResult<BrowserAccessStatus> {
    state.browser_access.invalidate();
    let _identity = state.identity_switch_lock.lock_routine().await;
    Ok(status(&state))
}
