//! Remote Messenger authority. It never borrows a local client's IPC kind.
//! HTTP/WebSocket adapters must enter here and recheck before writing private data.

use std::sync::Arc;

use ratspeak_ipc::{Cursor, EventEnvelope};
use ratspeak_runtime::browser_access::{BrowserPermit, policy};
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use zeroize::Zeroize;

use crate::commands::browser::access_error;
use crate::error::{AppError, AppResult};
use crate::events::{EventBus, Subscription};
use crate::state::AppState;
use crate::{Reply, State, dispatch};

pub struct RemoteMessenger {
    state: Arc<AppState>,
    bus: Arc<EventBus>,
    calls: Arc<Semaphore>,
}

struct Arguments(Value);

impl Drop for Arguments {
    fn drop(&mut self) {
        ratspeak_ipc::scrub(&mut self.0);
    }
}

impl RemoteMessenger {
    pub fn new(state: Arc<AppState>, bus: Arc<EventBus>) -> Self {
        Self {
            state,
            bus,
            calls: Arc::new(Semaphore::new(16)),
        }
    }

    /// Call again immediately before queueing each reply, event or file chunk.
    pub fn check(&self, permit: &BrowserPermit) -> AppResult<()> {
        let scope = self
            .state
            .browser_scope()
            .ok_or_else(|| AppError::unauthorized("This browser session has ended"))?;
        self.state
            .browser_access
            .check(&scope, permit)
            .map_err(access_error)
    }

    pub fn subscribe(
        &self,
        permit: &BrowserPermit,
        after: Option<&Cursor>,
    ) -> AppResult<Subscription> {
        self.check(permit)?;
        Ok(self.bus.subscribe(after))
    }

    pub fn may_forward(&self, permit: &BrowserPermit, event: &EventEnvelope) -> AppResult<bool> {
        self.check(permit)?;
        let current = self.state.current_session();
        Ok(policy::may_receive(&event.name)
            && self.bus.is_current(event)
            && event.igen == current.igen
            && event.rgen == current.rgen)
    }

    /// Project host-only diagnostics before either live delivery or replay.
    pub fn project_event(
        &self,
        permit: &BrowserPermit,
        event: &EventEnvelope,
    ) -> AppResult<Option<EventEnvelope>> {
        self.check(permit)?;
        let current = self.state.current_session();
        if !self.bus.is_current(event) || event.igen != current.igen || event.rgen != current.rgen {
            return Ok(None);
        }
        if event.name == "storage_error" {
            let mut safe = event.clone();
            safe.payload = json!({"message":"Ratspeak Core could not save a change. Check the host computer before trying again."});
            return Ok(Some(safe));
        }
        if event.name == "propagation_update" {
            let mut safe = event.clone();
            safe.payload = propagation_view(&event.payload);
            return Ok(Some(safe));
        }
        Ok(policy::may_receive(&event.name).then(|| event.clone()))
    }

    pub async fn call(&self, permit: BrowserPermit, name: &str, args: Value) -> AppResult<Reply> {
        let mut args = Arguments(args);
        if !policy::may_call(name) {
            return Err(AppError::forbidden(
                "This operation is unavailable to browser clients",
            ));
        }
        if (name == "block_contact" && args.0["args"]["escalate_to_blackhole"] == true)
            || (name == "unblock_contact" && args.0["args"]["also_remove_blackhole"] == true)
        {
            return Err(AppError::forbidden(
                "Network block changes require Ratspeak Core on the host",
            ));
        }
        let slot = self
            .calls
            .clone()
            .try_acquire_owned()
            .map_err(|_| AppError::new("busy", "Too many browser requests; try again"))?;
        let state = Arc::clone(&self.state);
        let name = name.to_owned();
        // A disconnected visitor cannot drop a lifecycle lease while a command's
        // blocking worker still runs. The bounded accepted call finishes independently.
        tokio::spawn(async move {
            let _slot = slot;
            state
                .identity_switch_lock
                .scope_routine(async {
                    let scope = state
                        .browser_scope()
                        .ok_or_else(|| AppError::unauthorized("This browser session has ended"))?;
                    state
                        .browser_access
                        .check(&scope, &permit)
                        .map_err(access_error)?;
                    let mut reply = ratspeak_common::session::scope(scope.session, async {
                        if policy::PROJECTED_COMMANDS.contains(&name.as_str()) {
                            project(&state, &scope.identity, &name).await
                        } else {
                            dispatch(Arc::clone(&state), &name, args.0.take()).await
                        }
                    })
                    .await?;
                    if let Err(error) = state.browser_access.check(&scope, &permit) {
                        scrub_reply(&mut reply);
                        return Err(access_error(error));
                    }
                    Ok(reply)
                })
                .await
        })
        .await
        .map_err(|_| AppError::internal("Browser request failed"))?
    }
}

fn scrub_reply(reply: &mut Reply) {
    match reply {
        Reply::Json(value) | Reply::Held(value, _) => ratspeak_ipc::scrub(value),
        Reply::Binary(bytes) => bytes.zeroize(),
    }
}

async fn project(state: &Arc<AppState>, identity: &str, name: &str) -> AppResult<Reply> {
    if name == "api_startup_progress" {
        return Ok(Reply::Json(
            json!({"stage":"ready", "hw_locked":null, "hw_locked_kind":null}),
        ));
    }
    if name == "api_propagation" {
        let status = crate::commands::network::api_propagation(State::new(state)).await?;
        let mut encoded = serde_json::to_value(status)
            .map_err(|_| AppError::internal("Inbox view unavailable"))?;
        let view = propagation_view(&encoded);
        ratspeak_ipc::scrub(&mut encoded);
        return Ok(Reply::Json(view));
    }
    if name == "api_app_settings" {
        let settings = crate::commands::interfaces::api_app_settings(State::new(state)).await?;
        return Ok(Reply::Json(json!({
            "peers_sort": settings.peers_sort,
            "hide_known_spam_peers": settings.hide_known_spam_peers,
            "paper_messages_enabled": settings.paper_messages_enabled,
            "lxmf_limit_1mb": settings.lxmf_limit_1mb,
            "lxmf_keep_trying": settings.lxmf_keep_trying,
            "public_channel_consent_version": settings.public_channel_consent_version,
            "public_channel_consent_required_version": settings.public_channel_consent_required_version,
            "text_scale_percent": 100, "theme_family": "nord", "theme_mode": "system",
            "haptics_enabled": false,
        })));
    }
    let identity = identity.to_owned();
    let row = crate::db::spawn_db(state.db.clone(), move |p| {
        crate::db::get_identity(&p, &identity)
    })
    .await
    .map_err(|_| AppError::internal("Identity view could not be read"))?
    .ok_or_else(|| AppError::unauthorized("This browser session has ended"))?;
    let view = match name {
        "api_identity" => json!({
            "exists": true, "hash": row.hash, "lxmf_destination": row.lxmf_hash,
            "display_name": row.display_name, "status": row.status,
        }),
        "api_list_identities" => json!([{
            "hash": row.hash, "lxmf_hash": row.lxmf_hash, "display_name": row.display_name,
            "status": row.status, "is_active": 1,
        }]),
        _ => return Err(AppError::forbidden("Browser view unavailable")),
    };
    Ok(Reply::Json(view))
}

fn propagation_view(value: &Value) -> Value {
    let mut view = serde_json::Map::new();
    for key in [
        "active_node",
        "network_available",
        "enabled",
        "node_hash",
        "propagation_node",
        "connected",
        "message_count",
        "mode",
        "favor_static",
        "auto_active_node",
        "awaiting_discovery",
        "static_nodes_known",
        "sync_state",
        "client_state",
        "transfer_progress",
        "transfer_size",
        "transfer_result",
        "downloaded_count",
        "committed_count",
        "duplicate_count",
        "policy_discarded_count",
        "user_deleted_count",
        "rejected_count",
        "retryable_count",
        "suppressed_count",
        "deferred_count",
        "next_retry",
        "admission_paused",
    ] {
        if let Some(value) = value.get(key) {
            view.insert(key.to_owned(), value.clone());
        }
    }
    Value::Object(view)
}

#[cfg(test)]
pub(crate) mod tests;
