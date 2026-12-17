//! Real `ratspeakd` processes, driven only through the IPC surface the apps
//! use. The runtime keeps process-wide state, so each host gets its own
//! process, as in production.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use ratspeak_ipc_client::{CallReply, ClientKind, Endpoint, HostClient, Incoming};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio::time::{Instant, timeout};

pub const SETUP: Duration = Duration::from_secs(30);
pub const CALL: Duration = Duration::from_secs(30);

pub async fn call(client: &HostClient, name: &str, payload: Value) -> Value {
    match timeout(CALL, client.call(name, payload)).await {
        Ok(Ok(CallReply::Json(value))) => value,
        Ok(Ok(CallReply::Binary(_))) => panic!("{name} replied with bytes"),
        Ok(Err(error)) => panic!("{name} failed: {} ({})", error.message, error.code),
        Err(_) => panic!("{name} did not answer within {CALL:?}"),
    }
}

#[allow(dead_code)]
pub async fn create_identity(client: &HostClient, nickname: &str) -> Value {
    call(
        client,
        "api_create_identity",
        json!({ "args": { "nickname": nickname } }),
    )
    .await
}

/// Subscribes and waits until the host has the subscription: a reply on the
/// same connection comes after it, while another connection's calls are not
/// ordered with it.
#[allow(dead_code)]
pub async fn subscribed(client: &HostClient) {
    client.subscribe(None).await.unwrap();
    call(client, "host_info", json!({})).await;
}

pub struct Daemon(pub Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Where a host's warnings go, outside its profile, so `connect` can say why
/// it never came up.
fn warnings_log(root: &Path) -> std::path::PathBuf {
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    std::env::temp_dir().join(format!("ratspeakd-{name}.log"))
}

#[allow(dead_code)]
pub fn daemon(root: &Path) -> Daemon {
    daemon_logging(root, "warn")
}

/// A host logging at `filter` (within the diagnostics allow-list), read back with `host_log`.
#[allow(dead_code)]
pub fn daemon_logging(root: &Path, filter: &str) -> Daemon {
    let log = std::fs::File::create(warnings_log(root)).unwrap();
    Daemon(
        Command::new(env!("CARGO_BIN_EXE_ratspeakd"))
            .arg("--data-dir")
            .arg(root)
            .env("RATSPEAK_DIAGNOSTICS", "1")
            .env("RUST_LOG", filter)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}

/// The last `lines` of a host's log, without its colours.
#[allow(dead_code)]
pub fn host_log(root: &Path, lines: usize) -> String {
    let log = std::fs::read_to_string(warnings_log(root)).unwrap_or_default();
    let mut plain = String::with_capacity(log.len());
    let mut chars = log.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            chars.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            plain.push(c);
        }
    }
    let all: Vec<&str> = plain.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

pub async fn connect(root: &Path, kind: ClientKind) -> (HostClient, Receiver<Incoming>) {
    let endpoint = Endpoint::for_data_root(root);
    let deadline = Instant::now() + SETUP;
    loop {
        match HostClient::connect(&endpoint, kind, "test").await {
            Ok(connected) => return connected,
            Err(error) => assert!(
                Instant::now() < deadline,
                "host never came up: {error}; its warnings: {}",
                std::fs::read_to_string(warnings_log(root)).unwrap_or_default()
            ),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait until the identity's runtime is up; returns its LXMF destination.
pub async fn ready(client: &HostClient, name: &str) -> String {
    let deadline = Instant::now() + SETUP;
    loop {
        let identity = call(client, "api_identity", json!({})).await;
        let progress = call(client, "api_startup_progress", json!({})).await;
        if let Some(lxmf) = identity["lxmf_destination"].as_str()
            && progress["stage"] == "ready"
            && !lxmf.is_empty()
        {
            return lxmf.to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "{name} never became ready: {progress}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Create the identity and wait until its runtime is up.
pub async fn set_up(client: &HostClient, name: &str) -> String {
    let created = call(
        client,
        "api_setup_complete",
        json!({ "args": { "display_name": name } }),
    )
    .await;
    assert_ne!(created["ok"], false, "setup failed: {created}");
    // Onboarding's second step starts the runtime under the new identity.
    call(client, "api_setup_restart", json!({})).await;
    ready(client, name).await
}

#[allow(dead_code)]
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Bob serves TCP on loopback and Alice connects to it.
#[allow(dead_code)]
pub async fn link_over_loopback(alice_network: &HostClient, bob_network: &HostClient) {
    let port = free_port();
    call(
        bob_network,
        "add_tcp_server",
        json!({ "args": { "name": "Loopback", "listen_ip": "127.0.0.1", "listen_port": port } }),
    )
    .await;
    // The server starts after the reply; a failure here, not a lost message later.
    let deadline = Instant::now() + SETUP;
    while tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err()
    {
        assert!(
            Instant::now() < deadline,
            "Bob's server on 127.0.0.1:{port} never listened"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    call(
        alice_network,
        "add_tcp_connection",
        json!({ "args": { "name": "Loopback", "host": "127.0.0.1", "port": port } }),
    )
    .await;
}
