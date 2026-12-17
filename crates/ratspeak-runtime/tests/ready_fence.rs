//! `ready` ends the start for the apps: what one asks on hearing it is not
//! refused by the transition that started the runtime, which still holds the
//! lifecycle lock when `ready` goes out. A request from before that
//! transition is still refused. Runtimes take process-wide locks, so these
//! tests live in their own binary and take turns.

use std::sync::Arc;

use ratspeak_runtime::config::DashboardConfig;
use ratspeak_runtime::db;
use ratspeak_runtime::state::AppState;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn state(root: &tempfile::TempDir) -> Arc<AppState> {
    state_with(root, "")
}

fn state_with(root: &tempfile::TempDir, interfaces: &str) -> Arc<AppState> {
    let data_root = root.path().to_path_buf();
    ratspeak_runtime::lxmf::initialize_storage_namespace(&data_root).unwrap();
    let rns_dir = data_root.join("rns");
    std::fs::create_dir_all(&rns_dir).unwrap();
    // Cheap announce stamps: a debug build makes the default value slowly.
    std::fs::write(
        rns_dir.join("config"),
        format!(
            "[reticulum]\nshare_instance = No\nenable_transport = No\n\n[stamps]\ndestination_value = 8\n\n[interfaces]\n{interfaces}"
        ),
    )
    .unwrap();
    let config = DashboardConfig {
        data_dir: data_root.join(".ratspeak"),
        data_root,
        rns_config_dir: rns_dir,
        rns_config_dir_overridden: true,
        max_log_entries: 20,
    };
    let pool = db::init_pool(&config.data_root).unwrap();
    db::init_schema(&pool).unwrap();
    Arc::new(AppState::new(
        config,
        pool,
        Arc::new(ratspeak_common::NoopEmitter),
    ))
}

/// Starts the runtime as every caller does, under the lifecycle lock, and
/// returns a request made once `ready` is out, while the lock is still held,
/// and one made before the start.
async fn start(
    state: &Arc<AppState>,
) -> (
    ratspeak_runtime::state::ActivityRequestFence,
    ratspeak_runtime::state::ActivityRequestFence,
) {
    let before = state.activity_request_fence();
    let transition = state.identity_switch_lock.lock().await;
    ratspeak_runtime::init_rns_lxmf(Arc::clone(state), state.config.data_root.clone()).await;
    assert_eq!(state.get_startup_stage(), "ready");
    let after_ready = state.activity_request_fence();
    drop(transition);
    (after_ready, before)
}

fn assert_fences(
    state: &AppState,
    after_ready: ratspeak_runtime::state::ActivityRequestFence,
    before: ratspeak_runtime::state::ActivityRequestFence,
) {
    assert!(
        state.is_current_activity_origin_fence(after_ready),
        "routine work asked for on hearing ready is refused"
    );
    assert!(!state.is_current_activity_origin_fence(before));
}

async fn assert_mutations(
    state: &AppState,
    after_ready: ratspeak_runtime::state::ActivityRequestFence,
    before: ratspeak_runtime::state::ActivityRequestFence,
) {
    let _mutation = state.identity_switch_lock.lock().await;
    assert!(
        state.is_current_activity_request_fence_after_identity_lock(after_ready),
        "an identity change asked for on hearing ready is refused"
    );
    assert!(!state.is_current_activity_request_fence_after_identity_lock(before));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_on_hearing_setup_ready_is_not_refused_by_the_start() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let state = state(&root);
    let (after_ready, before) = start(&state).await;
    assert_fences(&state, after_ready, before);
    assert_mutations(&state, after_ready, before).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_on_hearing_ready_is_not_refused_by_the_start() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let state = state(&root);
    let key = rns_identity::identity::Identity::new()
        .get_private_key()
        .unwrap()
        .to_vec();
    let hash = ratspeak_runtime::lxmf::LxmfManager::import_identity_to_data_dir(
        &state.config.data_dir,
        &key,
        "Fir",
        &state.db,
    )
    .unwrap()
    .0;
    db::set_active_identity(&state.db, &hash).unwrap();
    let (after_ready, before) = start(&state).await;
    assert!(state.lxmf.lock().unwrap().is_some(), "the runtime started");
    assert_fences(&state, after_ready, before);
    assert_mutations(&state, after_ready, before).await;
    ratspeak_runtime::shutdown_rns_lxmf(&state).await.unwrap();
}

/// A saved server is listening once `ready` is out, while the start still
/// holds the lock, and after it lets go: the start's own work is never refused
/// by its end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_server_listens_once_the_runtime_is_ready() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let state = state_with(
        &root,
        &format!(
            "  [[Saved]]\n    type = TCPServerInterface\n    enabled = yes\n    listen_ip = 127.0.0.1\n    listen_port = {port}\n"
        ),
    );
    let key = rns_identity::identity::Identity::new()
        .get_private_key()
        .unwrap()
        .to_vec();
    let hash = ratspeak_runtime::lxmf::LxmfManager::import_identity_to_data_dir(
        &state.config.data_dir,
        &key,
        "Fir",
        &state.db,
    )
    .unwrap()
    .0;
    db::set_active_identity(&state.db, &hash).unwrap();
    let listening = || async {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
        {
            if tokio::time::Instant::now() > deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        true
    };
    let transition = state.identity_switch_lock.lock().await;
    ratspeak_runtime::init_rns_lxmf(Arc::clone(&state), state.config.data_root.clone()).await;
    assert_eq!(state.get_startup_stage(), "ready");
    assert!(listening().await, "not listening at ready");
    drop(transition);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(listening().await, "not listening once the start let go");
    ratspeak_runtime::shutdown_rns_lxmf(&state).await.unwrap();
}
