//! A paired phone keeps reaching its computer after the computer drops off
//! the network and comes back, as after a phone moves from Wi-Fi to cellular:
//! the dead Link and its path are replaced without the user doing anything.

use std::time::Duration;

use ratspeak_bridge::addr::device_address;
use ratspeak_bridge::pairing::PairingCode;
use ratspeak_host::host::Host;
use ratspeak_host::profile::Profile;
use ratspeak_host::{HostLimits, HostOptions};
use ratspeak_ipc::Endpoint;
use ratspeak_ipc_client::{CallReply, ClientKind, HostClient, Incoming};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio::time::{Instant, timeout};

#[path = "support/hosts.rs"]
#[allow(dead_code)]
mod hosts;
use hosts::{call, connect, daemon, free_port, set_up};

#[path = "support/safari.rs"]
#[allow(dead_code)]
mod safari;

const PAGE: Duration = Duration::from_secs(40);
const PAIRING: Duration = Duration::from_secs(60);

fn quiet_root() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join(".ratspeak/reticulum");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config"),
        "[reticulum]\nenable_transport = False\nshare_instance = No\n\n[stamps]\ndestination_value = 8\ndestination_cost = 6\n\n[interfaces]\n",
    )
    .unwrap();
    root
}

async fn next_event(events: &mut Receiver<Incoming>, name: &str) -> Value {
    timeout(PAIRING, async {
        loop {
            match events.recv().await {
                Some(Incoming::Event(event)) if event.name == name => return event.payload,
                Some(_) => {}
                None => panic!("the event stream ended"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {name}"))
}

async fn bridge_until(client: &HostClient, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + PAIRING;
    loop {
        let status = call(client, "api_bridge", json!({})).await;
        if done(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "never {what}: {status}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn connect_phone(phone_app: &HostClient, port: u16) {
    call(
        phone_app,
        "add_tcp_connection",
        json!({ "args": { "name": "Loopback", "host": "127.0.0.1", "port": port } }),
    )
    .await;
}

fn get(address: &std::net::Ipv6Addr) -> String {
    format!("GET / HTTP/1.1\r\nHost: [{address}]\r\nUser-Agent: Safari\r\n\r\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_reaches_its_computer_again_after_the_computer_comes_back() {
    let (computer_root, phone_root) = (quiet_root(), quiet_root());
    let computer = daemon(computer_root.path());
    let phone = Host::start_with_options(
        phone_root.path().to_path_buf(),
        "test",
        HostLimits::desktop(),
        HostOptions {
            profile: Profile::PacketTunnel,
            ..HostOptions::at(Endpoint::for_data_root(phone_root.path()))
        },
    )
    .await
    .unwrap();
    let (computer_app, mut computer_events) =
        connect(computer_root.path(), ClientKind::NetworkApp).await;
    hosts::subscribed(&computer_app).await;
    let (phone_app, _phone_events) = connect(phone_root.path(), ClientKind::NetworkApp).await;
    set_up(&computer_app, "Computer").await;
    set_up(&phone_app, "Phone").await;
    let port = free_port();
    call(
        &computer_app,
        "add_tcp_server",
        json!({ "args": { "name": "Loopback", "listen_ip": "127.0.0.1", "listen_port": port } }),
    )
    .await;
    connect_phone(&phone_app, port).await;

    let opened = call(&computer_app, "open_bridge_pairing", json!({})).await;
    let qr = opened["text"].as_str().unwrap().to_owned();
    let address = device_address(&PairingCode::parse(&qr).unwrap().dest_hash);
    bridge_until(&computer_app, "serving", |status| status["serving"] == true).await;
    let started = timeout(
        PAIRING,
        phone_app.call("pair_bridge_device", json!({ "qr": qr })),
    )
    .await
    .expect("pairing answered")
    .unwrap_or_else(|error| panic!("pairing failed: {}", error.message));
    assert!(matches!(started, CallReply::Json(_)));
    let request = next_event(&mut computer_events, "bridge_pair_request").await;
    call(
        &computer_app,
        "answer_bridge_pairing",
        json!({ "requestId": request["request_id"], "approve": true }),
    )
    .await;
    bridge_until(&phone_app, "paired", |status| {
        status["device_pairing"]["state"] == "approved"
    })
    .await;

    let tunnel = phone.state.bridge.tunnel();
    let page = safari::fetch(tunnel, address, &get(&address), PAGE).await;
    assert_eq!(page.status, 401, "the computer answers: {}", page.head);

    // The computer goes away and comes back on the same profile and port.
    drop(computer_app);
    drop(computer);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let _computer = daemon(computer_root.path());
    let (computer_app, _events) = connect(computer_root.path(), ClientKind::NetworkApp).await;
    bridge_until(&computer_app, "serving again", |status| {
        status["serving"] == true
    })
    .await;

    // The very next page loads: the phone waits for its connection to return and replaces the
    // dead Link and its path on its own.
    let page = safari::fetch(tunnel, address, &get(&address), PAGE).await;
    assert_eq!(
        page.status, 401,
        "reached it again on the first try: {}",
        page.head
    );
    // A network change can recreate the phone's hub connection under a new interface: the stored
    // path then names one that is gone, and the next page must still load.
    call(
        &phone_app,
        "remove_tcp_connection",
        json!({ "name": "Loopback" }),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    connect_phone(&phone_app, port).await;
    let page = safari::fetch(tunnel, address, &get(&address), PAGE).await;
    assert_eq!(
        page.status, 401,
        "reached it over the new connection: {}",
        page.head
    );
    let status = call(&phone_app, "api_bridge", json!({})).await;
    assert_ne!(status["devices"][0]["state"], "radio_path", "{status}");

    let counts = tunnel.diagnostics();
    assert!(counts["fetched"].as_u64().unwrap() >= 3, "{counts}");
    // The phone's own account of how it reached the computer, for a real device's memory log.
    let events = counts["events"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|line| line.as_str().unwrap().contains("link: up, mdu")),
        "{counts}"
    );
}
