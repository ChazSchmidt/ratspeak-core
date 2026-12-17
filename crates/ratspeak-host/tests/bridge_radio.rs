//! Your devices never use radio: a computer reachable only through a hop
//! that keeps Links at the base MTU, as every radio does, is refused, though
//! the phone's own first hop is TCP. Phone (this process, the tunnel's
//! profile) — TCP — hub (`ratspeakd`, transport) — Pipe — computer
//! (`ratspeakd`), on throwaway profiles. The hub's server is a gateway, so it
//! looks for the paths its clients ask for.

use std::path::Path;
use std::time::Duration;

use ratspeak_host::host::Host;
use ratspeak_host::profile::Profile;
use ratspeak_host::{HostLimits, HostOptions};
use ratspeak_ipc::Endpoint;
use ratspeak_ipc_client::ClientKind;
use serde_json::json;
use tokio::time::{Instant, timeout};

#[path = "support/hosts.rs"]
#[allow(dead_code)]
mod hosts;
use hosts::{call, connect, daemon, free_port, set_up};

fn root_with(transport: bool, interfaces: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join(".ratspeak/reticulum");
    std::fs::create_dir_all(&config).unwrap();
    let transport = if transport { "True" } else { "False" };
    std::fs::write(
        config.join("config"),
        format!(
            "[reticulum]\nenable_transport = {transport}\nshare_instance = No\n\n[stamps]\ndestination_value = 8\ndestination_cost = 6\n\n[interfaces]\n{interfaces}"
        ),
    )
    .unwrap();
    root
}

/// The pipe's other end over loopback TCP, through a Python relay, since
/// Windows has no `nc`. Forward slashes: the command is split like `shlex`.
fn relay(mode: &str, port: u16) -> String {
    let python = std::env::var("PYTHON")
        .unwrap_or_else(|_| if cfg!(windows) { "python" } else { "python3" }.into());
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/bridge_radio/pipe_relay.py")
        .to_string_lossy()
        .replace('\\', "/");
    format!("{python} {script} {mode} {port}")
}

fn pipe(name: &str, command: &str) -> String {
    format!(
        "  [[{name}]]\n    type = PipeInterface\n    enabled = yes\n    command = {command}\n    respawn_delay = 1\n"
    )
}

async fn phone_host(root: &Path) -> Host {
    Host::start_with_options(
        root.to_path_buf(),
        "test",
        HostLimits::desktop(),
        HostOptions {
            profile: Profile::PacketTunnel,
            ..HostOptions::at(Endpoint::for_data_root(root))
        },
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_computer_behind_a_base_mtu_hop_is_refused() {
    let (tcp_port, pipe_port) = (free_port(), free_port());
    let hub_root = root_with(
        true,
        &format!(
            "  [[Phones]]\n    type = TCPServerInterface\n    enabled = yes\n    mode = gateway\n    listen_ip = 127.0.0.1\n    listen_port = {tcp_port}\n{}",
            pipe("Radio", &relay("listen", pipe_port))
        ),
    );
    let computer_root = root_with(false, &pipe("Radio", &relay("connect", pipe_port)));
    let phone_root = root_with(false, "");
    let _hub = daemon(hub_root.path());
    let _computer = daemon(computer_root.path());
    let phone = phone_host(phone_root.path()).await;
    let (hub_app, _h) = connect(hub_root.path(), ClientKind::NetworkApp).await;
    let (computer_app, _c) = connect(computer_root.path(), ClientKind::NetworkApp).await;
    let (phone_app, _p) = connect(phone_root.path(), ClientKind::NetworkApp).await;
    for client in [&hub_app, &computer_app, &phone_app] {
        client.set_visibility(true).await.unwrap();
    }
    set_up(&hub_app, "Hub").await;
    set_up(&computer_app, "Computer").await;
    set_up(&phone_app, "Phone").await;
    call(
        &phone_app,
        "add_tcp_connection",
        json!({ "args": { "name": "Hub", "host": "127.0.0.1", "port": tcp_port } }),
    )
    .await;

    let opened = call(&computer_app, "open_bridge_pairing", json!({})).await;
    let qr = opened["text"].as_str().unwrap().to_owned();

    // The path is found over TCP, but the Link the hub relays over the pipe
    // keeps the base MDU, so the phone closes it and says why.
    let deadline = Instant::now() + Duration::from_secs(90);
    let refused = loop {
        let attempt = timeout(
            Duration::from_secs(60),
            phone_app.call("pair_bridge_device", json!({ "qr": qr })),
        )
        .await
        .expect("pairing answered");
        match attempt {
            Err(error) if error.message.contains("only over radio") => break error,
            Err(error) => {
                // The pipe may still be connecting.
                assert!(
                    Instant::now() < deadline,
                    "never refused: {}",
                    error.message
                );
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Ok(reply) => panic!("paired over a base-MTU hop: {reply:?}"),
        }
    };
    assert_eq!(refused.code, "service_unavailable");
    // Held for a while: the next try refuses at once, without the mesh.
    let started = Instant::now();
    let again = phone_app
        .call("pair_bridge_device", json!({ "qr": qr }))
        .await
        .expect_err("still refused");
    assert!(again.message.contains("only over radio"));
    assert!(started.elapsed() < Duration::from_secs(2));
    let computer = call(&computer_app, "api_bridge", json!({})).await;
    assert_eq!(computer["phones"], json!([]));
    assert_eq!(computer["pairing"]["pending"], serde_json::Value::Null);

    drop(phone_app);
    timeout(Duration::from_secs(30), phone.stop())
        .await
        .unwrap();
}
