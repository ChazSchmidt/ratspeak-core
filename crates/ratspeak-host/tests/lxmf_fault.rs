//! A panic under the LXMF manager's lock poisons it. The host
//! restarts the run instead of serving on with messaging dead. Its own binary:
//! the runtime keeps process-wide state.

use std::sync::Arc;
use std::time::Duration;

use ratspeak_host::host::Host;
use ratspeak_ipc_client::{CallReply, ClientKind, HostClient};
use serde_json::{Value, json};
use tokio::time::Instant;

const SETUP: Duration = Duration::from_secs(30);

async fn call(client: &HostClient, name: &str, payload: Value) -> Value {
    match client.call(name, payload).await.unwrap() {
        CallReply::Json(value) => value,
        CallReply::Binary(_) => panic!("{name} replied with bytes"),
    }
}

async fn ready(client: &HostClient) {
    let deadline = Instant::now() + SETUP;
    loop {
        let progress = call(client, "api_startup_progress", json!({})).await;
        if progress["stage"] == "ready" {
            return;
        }
        assert!(Instant::now() < deadline, "never ready: {progress}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_poisoned_lxmf_manager_restarts_the_network() {
    let root = tempfile::tempdir().unwrap();
    let host = Host::start(root.path().to_path_buf(), "test")
        .await
        .unwrap();
    let (client, _events) = HostClient::connect(host.endpoint(), ClientKind::NetworkApp, "test")
        .await
        .unwrap();
    let created = call(
        &client,
        "api_setup_complete",
        json!({ "args": { "display_name": "A" } }),
    )
    .await;
    assert_ne!(created["ok"], false, "{created}");
    call(&client, "api_setup_restart", json!({})).await;
    ready(&client).await;
    assert!(host.state.lxmf.lock().unwrap().is_some());

    let state = Arc::clone(&host.state);
    let _ = std::thread::spawn(move || {
        let _held = state.lxmf.lock().unwrap();
        panic!("a delivery settled twice");
    })
    .join();
    // The panic poisoned the lock; the tick loop may clear it before this line runs.

    let deadline = Instant::now() + SETUP;
    while host.state.lxmf.is_poisoned()
        || host
            .state
            .lxmf
            .lock()
            .map_or(true, |manager| manager.is_none())
    {
        assert!(Instant::now() < deadline, "messaging stayed dead");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    ready(&client).await;
    host.stop().await;
}
