//! Explicit local stack ownership, separate from ordinary TCP interfaces.

use crate::State;
use crate::{
    error::{AppError, AppResult},
    state::AppState,
};
use ratspeak_api::Secret;
use ratspeak_api::network::{InstanceTest, NetworkRequest, OwnershipSnapshot, SharedAccess};
use ratspeak_runtime::network_ownership;
use std::sync::Arc;

#[ratspeak_host_macros::command(contract = ratspeak_api::network::GetNetworkOwnership)]
pub async fn api_network_ownership(
    state: State<'_, Arc<AppState>>,
) -> AppResult<OwnershipSnapshot> {
    Ok(network_ownership::snapshot(&state))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::TestSharedInstance)]
pub async fn test_shared_instance(
    state: State<'_, Arc<AppState>>,
    args: NetworkRequest,
) -> AppResult<InstanceTest> {
    network_ownership::test_connection(Arc::clone(&state), args)
        .await
        .map_err(AppError::bad_request)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::SetNetworkOwnership)]
pub async fn set_network_ownership(
    state: State<'_, Arc<AppState>>,
    args: NetworkRequest,
) -> AppResult<OwnershipSnapshot> {
    let state = Arc::clone(&state);
    tokio::spawn(async move {
        let result = network_ownership::apply(state.clone(), args).await;
        if result.is_ok() && network_ownership::local_interfaces_allowed(&state) {
            crate::commands::ble::restore_ble_peer_if_requested(state).await;
        }
        result
    })
    .await
    .map_err(|_| {
        AppError::internal("Network switch task failed; check network status before retrying.")
    })?
    .map_err(AppError::bad_request)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::ExportSharedAccess)]
pub async fn export_shared_access(
    state: State<'_, Arc<AppState>>,
    passcode: Option<Secret>,
    confirmed: Option<bool>,
) -> AppResult<Secret> {
    network_ownership::require_developer_mode(&state).map_err(AppError::bad_request)?;
    let active = crate::helpers::active_identity_id(&state);
    crate::commands::identity::reauthorize(&state, &active, passcode, confirmed).await?;
    network_ownership::export_access(&state)
        .map(Secret::new)
        .map_err(AppError::bad_request)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::ImportSharedAccess)]
pub async fn import_shared_access(
    state: State<'_, Arc<AppState>>,
    content: Secret,
) -> AppResult<SharedAccess> {
    network_ownership::require_developer_mode(&state).map_err(AppError::bad_request)?;
    network_ownership::import_access(content.expose()).map_err(AppError::bad_request)
}
