//! Ratspeak's handed-over profile, for Ratspeak Core to take
//! ([`crate::profile_move`]).

use std::sync::Arc;

use ratspeak_api::identity::{HandoverImported, HandoverOffer};

use crate::State;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

#[ratspeak_host_macros::command(contract = ratspeak_api::identity::GetHandover)]
pub async fn api_handover(state: State<'_, Arc<AppState>>) -> AppResult<HandoverOffer> {
    let state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || crate::profile_move::offer(&state))
        .await
        .map_err(|_| AppError::internal("the hand-over read panicked"))?
}

#[ratspeak_host_macros::command(contract = ratspeak_api::identity::ImportHandover)]
pub async fn import_handover(
    state: State<'_, Arc<AppState>>,
    switch_to: bool,
) -> AppResult<HandoverImported> {
    crate::profile_move::import_handover(&state, switch_to).await
}
