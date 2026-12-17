//! A switch between reading the active identity and touching the loaded one
//! must never rename, or re-status, the identity that took over.

mod support;

use std::sync::Arc;

use ratspeak_host::{config::DashboardConfig, db, lxmf::LxmfManager, state::AppState};
use serde_json::json;

fn mismatched_state() -> (Arc<AppState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    ratspeak_runtime::lxmf::initialize_storage_namespace(dir.path()).unwrap();
    let pool = db::init_pool(dir.path()).unwrap();
    db::init_schema(&pool).unwrap();
    db::save_identity(&pool, "alice", &"11".repeat(16), "Alice", "Alice");
    db::set_active_identity(&pool, "alice").unwrap();
    let state = Arc::new(AppState::new(
        DashboardConfig::new(dir.path().to_owned()),
        pool,
        Arc::new(ratspeak_common::NoopEmitter),
    ));
    // The loaded runtime belongs to a different identity than the active row.
    *state.lxmf.lock().unwrap() =
        Some(LxmfManager::load_or_create(dir.path(), None, None).unwrap());
    (state, dir)
}

#[test]
fn rename_and_status_refuse_an_identity_that_is_no_longer_active() {
    let (state, _dir) = mismatched_state();
    let loaded_name = || {
        state
            .lxmf
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .display_name
            .clone()
    };
    let before = loaded_name();

    let renamed = support::invoke(
        &state,
        "api_set_display_name",
        json!({ "args": { "display_name": "Mallory" } }),
    );
    assert_eq!(renamed.unwrap_err()["code"], "conflict");
    assert_eq!(loaded_name(), before);

    let restatused = support::invoke(&state, "set_identity_status", json!({ "status": "away" }));
    assert_eq!(restatused.unwrap_err()["code"], "conflict");
}

#[derive(Default)]
struct Names(std::sync::Mutex<Vec<String>>);

impl ratspeak_common::Emitter for Names {
    fn try_emit(
        &self,
        event: &str,
        _payload: serde_json::Value,
    ) -> Result<(), ratspeak_common::EmitError> {
        self.0.lock().unwrap().push(event.to_string());
        Ok(())
    }
}

// A block holds the lifecycle lock only to read its identity and that
// runtime's transport: a switch never waits on its network queries, and once
// one lands, the block still applies to the identity it was asked for but
// tells the next session's window nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_waiting_on_the_network_holds_no_lifecycle_lock() {
    use rns_transport::messages::{TransportMessage, TransportQueryResponse};
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const NEW: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    let dir = tempfile::tempdir().unwrap();
    ratspeak_runtime::lxmf::initialize_storage_namespace(dir.path()).unwrap();
    let pool = db::init_pool(dir.path()).unwrap();
    db::init_schema(&pool).unwrap();
    db::save_identity(&pool, A, &"11".repeat(16), "A", "A");
    db::save_identity(&pool, B, &"22".repeat(16), "B", "B");
    db::set_active_identity(&pool, A).unwrap();
    let names = Arc::new(Names::default());
    let state = Arc::new(AppState::new(
        DashboardConfig::new(dir.path().to_owned()),
        pool,
        names.clone(),
    ));
    let network_root = tempfile::tempdir().unwrap();
    std::fs::write(
        network_root.path().join("config"),
        "[reticulum]\nshare_instance = No\nenable_transport = No\n[interfaces]\n",
    )
    .unwrap();
    let mut manager = ratspeak_host::rns::RnsManager::init(
        network_root.path().to_str().unwrap(),
        Some(network_root.path().join("cache")),
        Arc::new(std::sync::atomic::AtomicBool::new(true)),
    )
    .await
    .unwrap();
    let network = manager.handle.clone();
    let (transport, mut queries) = tokio::sync::mpsc::channel(4);
    manager.handle.transport_tx = transport;
    *state.rns.write().unwrap() = Some(manager);

    let block = ratspeak_host::dispatch(
        state.clone(),
        "block_contact",
        json!({ "args": { "hash": NEW, "escalate_to_blackhole": true } }),
    );
    let switch = async {
        let Some(TransportMessage::Rpc { response_tx, .. }) = queries.recv().await else {
            panic!("no network query");
        };
        let transition = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            state.identity_switch_lock.lock(),
        )
        .await
        .expect("the block held the lifecycle lock across a network query");
        db::set_active_identity(&state.db, B).unwrap();
        state.bump_identity_session_generation();
        drop(transition);
        let _ = response_tx.send(TransportQueryResponse::HashResult(None));
        while let Ok(Some(query)) =
            tokio::time::timeout(std::time::Duration::from_millis(300), queries.recv()).await
        {
            if let TransportMessage::Rpc { response_tx, .. } = query {
                let _ = response_tx.send(TransportQueryResponse::BlackholeList(Vec::new()));
            }
        }
    };
    let (result, ()) = tokio::join!(block, switch);
    network.shutdown.trigger();
    result.expect("the block applies to the identity it was asked for");
    assert!(db::is_blocked(&state.db, NEW, A));
    assert!(!db::is_blocked(&state.db, NEW, B));
    let emitted = names.0.lock().unwrap();
    for event in ["contact_blocked", "contacts_update", "peer_removed"] {
        assert!(
            !emitted.iter().any(|name| name == event),
            "{event} reached the next session"
        );
    }
}

// A rename asked for while A was active, and that waited out a switch, is
// refused rather than renaming, and announcing, the next identity.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rename_that_waited_out_a_switch_is_refused() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let dir = tempfile::tempdir().unwrap();
    ratspeak_runtime::lxmf::initialize_storage_namespace(dir.path()).unwrap();
    let pool = db::init_pool(dir.path()).unwrap();
    db::init_schema(&pool).unwrap();
    db::save_identity(&pool, A, &"11".repeat(16), "", "");
    db::save_identity(&pool, B, &"22".repeat(16), "", "");
    db::set_active_identity(&pool, A).unwrap();
    let state = Arc::new(AppState::new(
        DashboardConfig::new(dir.path().to_owned()),
        pool,
        Arc::new(ratspeak_common::NoopEmitter),
    ));
    let switch = state.identity_switch_lock.lock().await;
    let mut rename = Box::pin(ratspeak_host::dispatch(
        state.clone(),
        "api_set_display_name",
        json!({ "args": { "display_name": "Renamed" } }),
    ));
    poll_fn(|cx| {
        let _ = rename.as_mut().poll(cx);
        Poll::Ready(())
    })
    .await;
    db::set_active_identity(&state.db, B).unwrap();
    state.bump_identity_session_generation();
    drop(switch);
    let Err(refused) = rename.await else {
        panic!("the rename landed");
    };
    assert_eq!(refused.code, "conflict");
    for identity in [A, B] {
        let row = db::get_identity(&state.db, identity).unwrap();
        assert_eq!(row.display_name, "", "{identity}");
    }
}

// Setup run against a locked identity, which the server's gate may not have
// seen yet, changes nothing and says to unlock first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_refuses_a_locked_identity_without_renaming_it() {
    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let dir = tempfile::tempdir().unwrap();
    ratspeak_runtime::lxmf::initialize_storage_namespace(dir.path()).unwrap();
    let pool = db::init_pool(dir.path()).unwrap();
    db::init_schema(&pool).unwrap();
    db::save_identity(&pool, HASH, &"bb".repeat(16), "Personal", "Alice");
    db::set_active_identity(&pool, HASH).unwrap();
    let state = Arc::new(AppState::new(
        DashboardConfig::new(dir.path().to_owned()),
        pool,
        Arc::new(ratspeak_common::NoopEmitter),
    ));
    state.set_hw_locked(Some(HASH.to_owned()));
    let before = db::get_identity(&state.db, HASH).unwrap();
    let generation = state.current_identity_session_generation();
    for display_name in [json!("Changed"), json!(null), json!("\0")] {
        let Err(refused) = ratspeak_host::dispatch(
            state.clone(),
            "api_setup_complete",
            json!({ "args": { "display_name": display_name } }),
        )
        .await
        else {
            panic!("setup ran on a locked identity");
        };
        assert_eq!(refused.code, "locked");
        assert_eq!(db::get_identity(&state.db, HASH).unwrap(), before);
        assert_eq!(state.hw_locked_hash().as_deref(), Some(HASH));
        assert_eq!(state.current_identity_session_generation(), generation);
    }
}
