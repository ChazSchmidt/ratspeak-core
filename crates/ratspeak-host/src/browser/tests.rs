//! The real dispatcher and database on disposable roots; no network, app,
//! runtime, certificate or listener is started by these tests.

use std::future::Future;
use std::task::Poll;
use std::time::Duration;

use ratspeak_api::browser::{BrowserAccessSettings, BrowserTransport};
use ratspeak_common::Emitter;
use ratspeak_runtime::browser_access::SessionTicket;

use super::*;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PEER: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

pub(crate) struct Fixture {
    pub(crate) state: Arc<AppState>,
    pub(crate) bus: Arc<EventBus>,
    remote: RemoteMessenger,
    pub(crate) _root: tempfile::TempDir,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let pool = crate::db::init_pool_with(
            root.path(),
            crate::db::PoolConfig {
                max_size: 1,
                min_idle: Some(1),
                idle_timeout: None,
                cache_kib: None,
            },
        )
        .unwrap();
        crate::db::init_schema(&pool).unwrap();
        crate::db::save_identity(&pool, A, &"11".repeat(16), "private nickname a", "First");
        crate::db::save_identity(&pool, B, &"22".repeat(16), "private nickname b", "Second");
        crate::db::set_active_identity(&pool, A).unwrap();
        let bus = EventBus::new("browser-test-epoch".into());
        let state = Arc::new(AppState::new(
            crate::config::DashboardConfig::new(root.path().to_owned()),
            pool,
            bus.clone(),
        ));
        state.set_startup_stage("ready");
        bus.attach(&state);
        let remote = RemoteMessenger::new(state.clone(), bus.clone());
        Self {
            state,
            bus,
            remote,
            _root: root,
        }
    }

    async fn local(&self, command: &str, args: Value) -> AppResult<Value> {
        match dispatch(self.state.clone(), command, args).await? {
            Reply::Json(value) => Ok(value),
            _ => panic!("expected JSON from {command}"),
        }
    }

    pub(crate) async fn pair(&self) -> SessionTicket {
        let settings = BrowserAccessSettings {
            enabled: true,
            ..Default::default()
        };
        // While Web access is hidden the command refuses "on"; the authority is still tested.
        if ratspeak_runtime::browser_access::OFFERED {
            self.local("set_browser_access", json!({"settings": settings}))
                .await
                .unwrap();
        } else {
            let encoded = self
                .state
                .browser_access
                .serialize_settings(settings.clone())
                .unwrap();
            crate::db::try_set_setting(
                &self.state.db,
                ratspeak_runtime::browser_access::SETTINGS_KEY,
                &encoded,
            )
            .unwrap();
            self.state.browser_access.apply_settings(settings).unwrap();
        }
        let configuration = self
            .state
            .browser_access
            .subscribe_settings()
            .borrow()
            .clone();
        self.state.browser_access.listener_state(
            &configuration,
            Some("https://127.0.0.1:5050".into()),
            None,
            None,
            None,
        );
        self.local("open_browser_pairing", json!({})).await.unwrap();
        let scope = self.state.browser_scope().unwrap();
        let pending = self
            .state
            .browser_access
            .request_pairing(
                &scope,
                "127.0.0.1".parse().unwrap(),
                "Test browser",
                BrowserTransport::Https,
            )
            .unwrap();
        self.local(
            "approve_browser",
            json!({"requestId": pending.request.request_id}),
        )
        .await
        .unwrap();
        self.state
            .browser_access
            .exchange(
                &scope,
                pending.cookie.expose(),
                pending.csrf.expose(),
                BrowserTransport::Https,
            )
            .unwrap()
    }

    async fn invoke(&self, session: &SessionTicket, name: &str, args: Value) -> AppResult<Value> {
        match self.remote.call(session.permit.clone(), name, args).await? {
            Reply::Json(value) => Ok(value),
            _ => panic!("expected JSON from {name}"),
        }
    }
}

#[tokio::test]
async fn pairing_control_is_typed_and_settings_persist_without_grants() {
    let f = Fixture::new();
    assert_eq!(
        f.local("api_browser_access", json!({})).await.unwrap()["listener"],
        "disabled"
    );
    let session = f.pair().await;
    let status = f.local("api_browser_access", json!({})).await.unwrap();
    assert_eq!(status["browsers"].as_array().unwrap().len(), 1);
    let stored =
        crate::db::get_setting(&f.state.db, ratspeak_runtime::browser_access::SETTINGS_KEY)
            .unwrap();
    assert!(!stored.contains(session.cookie.expose()));
    assert!(!stored.contains(session.csrf.expose()));
    assert!(!stored.contains("Test browser"));
    assert!(
        ratspeak_runtime::browser_access::BrowserAccess::from_stored(Some(&stored))
            .status(f.state.browser_scope().as_ref())
            .browsers
            .is_empty()
    );
    let renamed = f
        .local(
            "rename_browser",
            json!({"sessionId":status["browsers"][0]["session_id"], "label":"Office browser"}),
        )
        .await
        .unwrap();
    assert_eq!(renamed["browsers"][0]["label"], "Office browser");
    f.remote.check(&session.permit).unwrap();
    assert!(
        f.local(
            "rename_browser",
            json!({"sessionId":status["browsers"][0]["session_id"], "label":"bad\nname"})
        )
        .await
        .is_err()
    );
    f.local(
        "revoke_browser",
        json!({"sessionId": status["browsers"][0]["session_id"]}),
    )
    .await
    .unwrap();
    assert!(f.remote.check(&session.permit).is_err());
}

#[tokio::test]
async fn browser_dispatch_reads_and_mutates_only_the_approved_identity() {
    let f = Fixture::new();
    let session = f.pair().await;
    f.invoke(
        &session,
        "add_contact",
        json!({"args": {"hash": PEER, "display_name": "Contact"}}),
    )
    .await
    .unwrap();
    assert_eq!(crate::db::get_all_contacts(&f.state.db, A).len(), 1);
    assert!(crate::db::get_all_contacts(&f.state.db, B).is_empty());
    assert_eq!(
        f.invoke(&session, "api_contacts", json!({})).await.unwrap()[0]["hash"],
        PEER
    );
    let identities = f
        .invoke(&session, "api_list_identities", json!({}))
        .await
        .unwrap();
    let encoded = identities.to_string();
    assert_eq!(identities.as_array().unwrap().len(), 1);
    assert!(encoded.contains(A));
    assert!(!encoded.contains(B));
    for hidden in [
        "private nickname",
        "has_mnemonic",
        "passcode_protected",
        "hw_serial",
        "propagation_node",
    ] {
        assert!(!encoded.contains(hidden), "{hidden}");
    }
    assert_eq!(
        f.invoke(&session, "api_identity", json!({})).await.unwrap()["hash"],
        A
    );
    let settings = f
        .invoke(&session, "api_app_settings", json!({}))
        .await
        .unwrap();
    assert!(settings.get("hardware_session_timeout").is_none());
    assert!(settings.get("developer_mode").is_none());
}

#[tokio::test]
async fn browser_cannot_approve_itself_change_network_blocks_or_call_native_administration() {
    let f = Fixture::new();
    let session = f.pair().await;
    for name in [
        "approve_browser",
        "rename_browser",
        "set_browser_access",
        "switch_identity",
        "unlock_identity",
        "api_factory_reset",
        "api_export_identity_reticulum_base64",
        "api_list_network_interfaces",
        "host_info",
        "voice_call",
        "voice_memo_start",
        "unknown_future_command",
    ] {
        assert_eq!(
            f.invoke(&session, name, json!({})).await.unwrap_err().code,
            "forbidden",
            "{name}"
        );
    }
    for (name, args) in [
        (
            "block_contact",
            json!({"args": {"hash": PEER, "escalate_to_blackhole": true}}),
        ),
        (
            "unblock_contact",
            json!({"args": {"hash": PEER, "also_remove_blackhole": true}}),
        ),
    ] {
        assert_eq!(
            f.invoke(&session, name, args).await.unwrap_err().code,
            "forbidden"
        );
    }
    assert_eq!(crate::helpers::active_identity_id(&f.state), A);
}

#[tokio::test]
async fn a_browser_call_queued_before_a_switch_cannot_mutate_the_next_identity() {
    let f = Fixture::new();
    let session = f.pair().await;
    let transition = f.state.identity_switch_lock.lock().await;
    let call = f.invoke(&session, "add_contact", json!({"args": {"hash": PEER}}));
    tokio::pin!(call);
    std::future::poll_fn(|cx| {
        assert!(call.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    crate::db::set_active_identity(&f.state.db, B).unwrap();
    f.state.bump_identity_session_generation();
    drop(transition);
    assert_eq!(call.await.unwrap_err().code, "unauthorized");
    assert!(crate::db::get_all_contacts(&f.state.db, A).is_empty());
    assert!(crate::db::get_all_contacts(&f.state.db, B).is_empty());
}

#[tokio::test]
async fn lock_revoke_and_runtime_restart_end_browser_calls_and_streams() {
    for action in ["lock", "revoke", "restart"] {
        let f = Fixture::new();
        let session = f.pair().await;
        let mut subscription = f.remote.subscribe(&session.permit, None).unwrap();
        f.bus.try_emit("unread_total", json!({"count": 1})).unwrap();
        let event = subscription.live.recv().await.unwrap();
        assert!(f.remote.may_forward(&session.permit, &event).unwrap());
        match action {
            "lock" => f.state.set_hw_locked(Some(A.into())),
            "revoke" => {
                f.local("revoke_all_browsers", json!({})).await.unwrap();
            }
            "restart" => {
                f.state.begin_runtime_session();
            }
            _ => unreachable!(),
        }
        assert!(
            f.remote.may_forward(&session.permit, &event).is_err(),
            "{action}"
        );
        assert_eq!(
            f.invoke(&session, "api_contacts", json!({}))
                .await
                .unwrap_err()
                .code,
            "unauthorized"
        );
    }
}

#[tokio::test]
async fn browser_event_capabilities_filter_both_live_and_replayed_private_host_events() {
    let f = Fixture::new();
    let session = f.pair().await;
    let cursor = f.bus.cursor();
    let mut live = f.remote.subscribe(&session.permit, None).unwrap();
    f.bus.try_emit("network_ownership", json!({})).unwrap();
    f.bus.try_emit("contacts_update", json!([])).unwrap();
    assert!(
        !f.remote
            .may_forward(&session.permit, &live.live.recv().await.unwrap())
            .unwrap()
    );
    assert!(
        f.remote
            .may_forward(&session.permit, &live.live.recv().await.unwrap())
            .unwrap()
    );
    let replay = f
        .remote
        .subscribe(&session.permit, Some(&cursor))
        .unwrap()
        .replay
        .unwrap();
    let allowed = replay
        .iter()
        .filter(|e| f.remote.may_forward(&session.permit, e).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(allowed.len(), 1);
    assert_eq!(allowed[0].name, "contacts_update");
}

#[tokio::test]
async fn browser_storage_warning_never_contains_host_diagnostics_in_live_or_replay() {
    let f = Fixture::new();
    let session = f.pair().await;
    let cursor = f.bus.cursor();
    let mut subscription = f.remote.subscribe(&session.permit, None).unwrap();
    f.bus.try_emit("storage_error", json!({
        "message":"private path /owner/private.db", "operation":"secret operation", "details":"diagnostic canary"
    })).unwrap();
    let live = subscription.live.recv().await.unwrap();
    assert!(!f.remote.may_forward(&session.permit, &live).unwrap());
    let replay = f
        .remote
        .subscribe(&session.permit, Some(&cursor))
        .unwrap()
        .replay
        .unwrap();
    for event in [live.as_ref(), &replay[0]] {
        let projected = f
            .remote
            .project_event(&session.permit, event)
            .unwrap()
            .unwrap();
        assert_eq!(projected.name, "storage_error");
        assert_eq!(projected.payload.as_object().unwrap().len(), 1);
        let encoded = serde_json::to_string(&projected).unwrap();
        for secret in ["private.db", "secret operation", "diagnostic canary"] {
            assert!(!encoded.contains(secret));
        }
    }
    f.bus.try_emit("propagation_update", json!({
        "client_state":"Idle", "hosting_options":{"path":"private inbox path"},
        "hosting_status":{"reason":"host diagnostics canary"}, "local_node_hash":"local host canary"
    })).unwrap();
    let inbox = subscription.live.recv().await.unwrap();
    assert!(!f.remote.may_forward(&session.permit, &inbox).unwrap());
    let projected = f
        .remote
        .project_event(&session.permit, &inbox)
        .unwrap()
        .unwrap();
    assert_eq!(projected.payload, json!({"client_state":"Idle"}));
}

#[tokio::test]
async fn nested_command_routine_sections_share_one_lease_and_workers_can_retain_it() {
    let lock = crate::state::IdentitySwitchLock::new();
    let lease = tokio::time::timeout(
        Duration::from_secs(1),
        lock.scope_routine(async {
            let _borrowed = lock.lock_routine().await;
            lock.lock_routine_owned().await
        }),
    )
    .await
    .expect("nested routine sections must not deadlock");
    assert!(
        tokio::time::timeout(Duration::from_millis(20), lock.lock())
            .await
            .is_err()
    );
    drop(lease);
    drop(
        tokio::time::timeout(Duration::from_secs(1), lock.lock())
            .await
            .unwrap(),
    );
    let other = crate::state::IdentitySwitchLock::new();
    lock.scope_routine(async {
        let _other = other.lock_routine().await;
        assert!(
            tokio::time::timeout(Duration::from_millis(20), other.lock())
                .await
                .is_err(),
            "a lease cannot bypass a different lifecycle lock"
        );
    })
    .await;
}

/// Web access is hidden this round: nothing turns it on. Undo with `OFFERED`.
#[tokio::test]
async fn web_access_cannot_be_turned_on_while_hidden() {
    const { assert!(!ratspeak_runtime::browser_access::OFFERED) };
    let f = Fixture::new();
    let settings = BrowserAccessSettings {
        enabled: true,
        ..Default::default()
    };
    let error = f
        .local("set_browser_access", json!({"settings": settings}))
        .await
        .unwrap_err();
    assert_eq!(error.code, "bad_request");
    assert!(!f.state.browser_access.settings().enabled);
    assert!(
        crate::db::get_setting(&f.state.db, ratspeak_runtime::browser_access::SETTINGS_KEY)
            .is_none()
    );
}

#[tokio::test]
async fn failed_configuration_writes_leave_the_running_authority_intact() {
    let f = Fixture::new();
    let session = f.pair().await;
    let previous = f.state.browser_access.settings();
    let mut changed = previous.clone();
    changed.enabled = false;
    f.state
        .db
        .get()
        .unwrap()
        .execute_batch("PRAGMA query_only = ON")
        .unwrap();
    let error = f
        .local("set_browser_access", json!({"settings": changed}))
        .await
        .unwrap_err();
    assert_eq!(error.code, "database_unavailable");
    assert_eq!(f.state.browser_access.settings(), previous);
    f.remote.check(&session.permit).unwrap();
}

#[tokio::test]
async fn cancelling_a_scope_cannot_release_a_lease_still_used_by_a_blocking_worker() {
    let lock = Arc::new(crate::state::IdentitySwitchLock::new());
    let (started, wait_started) = tokio::sync::oneshot::channel();
    let (release, wait_release) = tokio::sync::oneshot::channel();
    let (finished, wait_finished) = tokio::sync::oneshot::channel();
    let task_lock = lock.clone();
    let task = tokio::spawn(async move {
        task_lock
            .scope_routine(async {
                let lease = task_lock.lock_routine_owned().await;
                tokio::task::spawn_blocking(move || {
                    let _ = started.send(());
                    let _ = wait_release.blocking_recv();
                    drop(lease);
                    let _ = finished.send(());
                })
                .await
                .unwrap();
            })
            .await;
    });
    tokio::time::timeout(Duration::from_secs(2), wait_started)
        .await
        .unwrap()
        .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(
        tokio::time::timeout(Duration::from_millis(20), lock.lock())
            .await
            .is_err()
    );
    let _ = release.send(());
    tokio::time::timeout(Duration::from_secs(2), wait_finished)
        .await
        .unwrap()
        .unwrap();
    drop(
        tokio::time::timeout(Duration::from_secs(2), lock.lock())
            .await
            .unwrap(),
    );
}
