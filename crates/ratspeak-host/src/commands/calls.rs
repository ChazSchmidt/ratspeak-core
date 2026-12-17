//! The call log: each identity's calls as the host saw them end, and how many
//! missed ones the messenger has not shown yet.

use std::sync::Arc;

use ratspeak_api::events;
use ratspeak_api::voice::{CallHistory, CallLogSummary, CallRecord};
use serde_json::json;

use crate::State;
use crate::error::{AppError, AppResult};
use crate::helpers::active_identity_id;
use crate::state::AppState;

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;

fn identity(state: &AppState) -> AppResult<String> {
    let identity_id = active_identity_id(state);
    if identity_id.is_empty() {
        return Err(AppError::conflict("no active identity"));
    }
    Ok(identity_id)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::voice::GetCallHistory)]
pub async fn api_call_history(
    state: State<'_, Arc<AppState>>,
    limit: Option<u32>,
    before: Option<f64>,
) -> AppResult<CallHistory> {
    let identity_id = identity(&state)?;
    let limit = limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    crate::db::spawn_db(state.db.clone(), move |pool| {
        let rows = crate::db::call_history(&pool, &identity_id, limit, before)?;
        let mut names = std::collections::BTreeMap::new();
        let calls = rows
            .into_iter()
            .filter_map(|row| {
                let name = names
                    .entry(row.peer.clone())
                    .or_insert_with(|| {
                        ratspeak_runtime::contact_name_from_db(&pool, &row.peer, &identity_id)
                    })
                    .clone();
                Some(CallRecord {
                    id: row.id,
                    direction: serde_json::from_value(json!(row.direction)).ok()?,
                    outcome: serde_json::from_value(json!(row.outcome)).ok()?,
                    peer: row.peer,
                    name,
                    started_at: row.started_at,
                    duration_secs: row.duration_secs,
                    seen: row.seen,
                })
            })
            .collect();
        Ok::<_, String>(CallHistory {
            calls,
            missed_unseen: crate::db::missed_unseen_calls(&pool, &identity_id),
        })
    })
    .await
    .map_err(|_| AppError::internal("call log task failed"))?
    .map_err(AppError::database_unavailable)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::voice::MarkCallsSeen)]
pub async fn call_log_mark_seen(
    state: State<'_, Arc<AppState>>,
    until: f64,
) -> AppResult<CallLogSummary> {
    let identity_id = identity(&state)?;
    let summary = crate::db::spawn_db(state.db.clone(), move |pool| {
        crate::db::mark_calls_seen(&pool, &identity_id, until)?;
        Ok::<_, String>(CallLogSummary {
            missed_unseen: crate::db::missed_unseen_calls(&pool, &identity_id),
        })
    })
    .await
    .map_err(|_| AppError::internal("call log task failed"))?
    .map_err(AppError::database_unavailable)?;
    state.emit::<events::CallLogChanged>(&summary);
    Ok(summary)
}
