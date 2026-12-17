//! Peers-list IPC: one-shot snapshot then `peer_updated` / `peer_removed`.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::State;
use ratspeak_api::contacts::Peer;

use crate::db;
use crate::error::AppResult;
use crate::state::AppState;

pub const PEER_RECENCY_SECS: f64 = 7.0 * 86400.0;

#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::GetPeersSnapshot)]
pub async fn api_get_peers_snapshot(state: State<'_, Arc<AppState>>) -> AppResult<Vec<Peer>> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let cutoff = now - PEER_RECENCY_SECS;
    let pool = state.db.clone();
    let identity_id = crate::helpers::active_identity_id(&state);
    let rows = db::spawn_db(pool, move |p| {
        db::get_peers_snapshot(&p, cutoff, &identity_id)
    })
    .await
    .unwrap_or_else(|_| {
        tracing::error!(reason = "task_panicked", "peers-snapshot db task panicked");
        Vec::new()
    });
    Ok(rows
        .into_iter()
        .map(|row| ratspeak_runtime::peer_view_with_signal(&state, row))
        .collect())
}
