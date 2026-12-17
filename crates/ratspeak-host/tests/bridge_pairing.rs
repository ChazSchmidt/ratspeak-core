//! Your devices end to end on throwaway profiles: a computer (`ratspeakd`)
//! and a phone (this process's host on the packet tunnel's profile) over
//! loopback TCP. The phone pairs by the computer's QR code, then Safari,
//! played by a smoltcp client at the phone's address, logs in and loads the
//! computer's page through the tunnel's packets.

use std::time::Duration;

use ratspeak_bridge::addr::device_address;
use ratspeak_bridge::pairing::PairingCode;
use ratspeak_host::host::Host;
use ratspeak_host::profile::Profile;
use ratspeak_host::{HostLimits, HostOptions};
use ratspeak_ipc::Endpoint;
use ratspeak_ipc_client::{ClientKind, HostClient, Incoming};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio::time::{Instant, timeout};

#[path = "support/hosts.rs"]
mod hosts;
use hosts::{call, connect, daemon, link_over_loopback, set_up};

#[path = "support/safari.rs"]
mod safari;

const PAGE: Duration = Duration::from_secs(40);
const PAIRING: Duration = Duration::from_secs(60);

/// A profile with no interfaces yet whose announces take a cheap stamp.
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

async fn phone_host(root: &std::path::Path) -> Host {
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

async fn next_event(events: &mut Receiver<Incoming>, name: &str, within: Duration) -> Value {
    timeout(within, async {
        loop {
            match events.recv().await {
                Some(Incoming::Event(event)) if event.name == name => return event.payload,
                Some(_) => {}
                None => panic!("the event stream ended"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {name} within {within:?}"))
}

/// Polls `api_bridge` until `done` holds.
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

fn get(address: &std::net::Ipv6Addr, target: &str, extra: &str) -> String {
    format!("GET {target} HTTP/1.1\r\nHost: [{address}]\r\nUser-Agent: Safari\r\n{extra}\r\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_pairs_logs_in_and_loads_the_computers_page() {
    let (computer_root, phone_root) = (quiet_root(), quiet_root());
    let _computer = daemon(computer_root.path());
    let phone = phone_host(phone_root.path()).await;
    let (computer_app, mut computer_events) =
        connect(computer_root.path(), ClientKind::NetworkApp).await;
    hosts::subscribed(&computer_app).await;
    let (phone_app, _phone_events) = connect(phone_root.path(), ClientKind::NetworkApp).await;
    for client in [&computer_app, &phone_app] {
        client.set_visibility(true).await.unwrap();
    }
    set_up(&computer_app, "Computer").await;
    set_up(&phone_app, "Phone").await;

    let status = call(&phone_app, "api_bridge", json!({})).await;
    assert_eq!(status["client_available"], true);
    assert_eq!(status["serve_available"], false);
    let refused = phone_app
        .call("set_bridge_share", json!({ "enabled": true }))
        .await
        .expect_err("a phone shares no page");
    assert_eq!(refused.code, "forbidden");

    link_over_loopback(&phone_app, &computer_app).await;

    // The computer opens a window; its QR names its own bridge destination.
    let opened = call(&computer_app, "open_bridge_pairing", json!({})).await;
    let qr = opened["text"].as_str().unwrap().to_owned();
    assert!(opened["svg"].as_str().unwrap().starts_with("<?xml"));
    assert!(opened["expires_in_seconds"].as_u64().unwrap() <= 300);
    let dest = PairingCode::parse(&qr).unwrap().dest_hash;
    let address = device_address(&dest);
    let status = bridge_until(&computer_app, "serving", |status| status["serving"] == true).await;
    assert_eq!(status["sharing"], true);
    assert!(
        computer_root
            .path()
            .join(".ratspeak/reticulum/storage/identities/bridge")
            .is_file()
    );

    // The phone scans it; both sides show the same six digits.
    let started = timeout(
        PAIRING,
        phone_app.call(
            "pair_bridge_device",
            json!({ "qr": qr, "phoneName": "Test iPhone" }),
        ),
    )
    .await
    .expect("pairing answered")
    .unwrap_or_else(|error| panic!("pairing failed: {}", error.message));
    let started = match started {
        ratspeak_ipc_client::CallReply::Json(value) => value,
        other => panic!("{other:?}"),
    };
    let request = next_event(&mut computer_events, "bridge_pair_request", PAIRING).await;
    assert_eq!(request["name"], "Test iPhone");
    assert_eq!(request["comparison_code"], started["comparison_code"]);
    assert_eq!(
        started["comparison_code"].as_str().unwrap().len(),
        7,
        "\"482 913\""
    );
    call(
        &computer_app,
        "answer_bridge_pairing",
        json!({ "requestId": request["request_id"], "approve": true }),
    )
    .await;
    let status = bridge_until(&phone_app, "paired", |status| {
        status["device_pairing"]["state"] == "approved"
    })
    .await;
    let device_id = status["devices"][0]["device_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(device_id, hex::encode(dest));
    let computer = call(&computer_app, "api_bridge", json!({})).await;
    assert_eq!(computer["phones"][0]["name"], "Test iPhone");
    let phone_id = computer["phones"][0]["phone_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Without a session the page says to open it from Ratspeak Core.
    let tunnel = phone.state.bridge.tunnel();
    let page = safari::fetch(tunnel, address, &get(&address, "/", ""), PAGE).await;
    assert_eq!(page.status, 401, "{}", page.head);
    assert!(page.body.contains("Open this page from Ratspeak Core"));

    // Open page: a one-time code, exchanged in Safari for a cookie.
    let login = call(
        &phone_app,
        "bridge_page_login",
        json!({ "deviceId": device_id }),
    )
    .await;
    let url = login["url"].as_str().unwrap().to_owned();
    let target = url
        .strip_prefix(&format!("http://[{address}]"))
        .expect("the device's own address")
        .to_owned();
    let redirect = safari::fetch(tunnel, address, &get(&address, &target, ""), PAGE).await;
    assert_eq!(redirect.status, 303, "{}", redirect.head);
    assert_eq!(redirect.header("Location"), Some("/"));
    let cookie = redirect
        .header("Set-Cookie")
        .and_then(|cookie| cookie.split(';').next())
        .unwrap()
        .to_owned();
    assert!(redirect.header("Set-Cookie").unwrap().contains("HttpOnly"));
    let again = safari::fetch(tunnel, address, &get(&address, &target, ""), PAGE).await;
    assert_eq!(again.status, 401, "a code works once");

    let page = safari::fetch(
        tunnel,
        address,
        &get(&address, "/", &format!("Cookie: {cookie}\r\n")),
        PAGE,
    )
    .await;
    assert_eq!(page.status, 200, "{}", page.head);
    assert!(page.body.contains("<span class=\"d\"></span>Online"));
    assert!(page.body.contains("Round trip"));
    assert!(page.header("Cache-Control").unwrap().contains("no-store"));
    assert!(!page.body.contains(&hex::encode(dest)), "no hashes shown");
    let computer = call(&computer_app, "api_bridge", json!({})).await;
    assert_eq!(computer["phones"][0]["sessions"], 1);
    // The tunnel's memory log counts each step those four loads took.
    let counts = tunnel.diagnostics();
    for key in ["taken", "queued", "pulled"] {
        assert!(counts[key].as_u64().unwrap() > 0, "{key}: {counts}");
    }
    assert_eq!(counts["fetched"], 4, "{counts}");
    assert_eq!(counts["failed"], 0, "{counts}");
    assert_eq!(counts["stack"]["accepted"], 4, "{counts}");
    assert_eq!(counts["stack"]["requests"], 4, "{counts}");
    assert_eq!(counts["stack"]["wrong_source"], 0, "{counts}");
    // Your devices says how the Link went: one hop over loopback TCP.
    let status = call(&phone_app, "api_bridge", json!({})).await;
    let route = &status["devices"][0]["route"];
    assert!(
        route["interface"]
            .as_str()
            .is_some_and(|name| !name.is_empty()),
        "{route}"
    );
    assert_eq!(route["hops"], 1);
    assert_eq!(route["local_network"], false);

    // Anything else in the range, or another port, never reaches the mesh.
    let mut other = dest;
    other[0] ^= 1;
    let stranger = device_address(&other);
    let refused = safari::fetch(tunnel, stranger, &get(&stranger, "/", ""), PAGE).await;
    assert!(refused.reset && refused.status == 0);

    // A removed phone's cookie opens nothing: the computer no longer knows it.
    call(
        &computer_app,
        "remove_bridge_phone",
        json!({ "phoneId": phone_id }),
    )
    .await;
    let page = safari::fetch(
        tunnel,
        address,
        &get(&address, "/", &format!("Cookie: {cookie}\r\n")),
        PAGE,
    )
    .await;
    assert_eq!(page.status, 403, "{}", page.head);
    assert!(page.body.contains("isn’t paired"));
    let refused = phone_app
        .call("bridge_page_login", json!({ "deviceId": device_id }))
        .await
        .expect_err("an unpaired phone gets no code");
    assert!(refused.message.contains("no longer has this iPhone paired"));
    bridge_until(&phone_app, "removed by the computer", |status| {
        status["devices"][0]["state"] == "removed"
    })
    .await;

    // An unattended host's window pairs without asking.
    call(
        &phone_app,
        "remove_bridge_device",
        json!({ "deviceId": device_id }),
    )
    .await;
    let opened = call(
        &computer_app,
        "open_bridge_pairing",
        json!({ "minutes": 60, "approveAutomatically": true }),
    )
    .await;
    assert_eq!(opened["approve_automatically"], true);
    assert!(opened["expires_in_seconds"].as_u64().unwrap() > 3000);
    call(
        &phone_app,
        "pair_bridge_device",
        json!({ "qr": opened["text"] }),
    )
    .await;
    bridge_until(&phone_app, "paired unattended", |status| {
        status["device_pairing"]["state"] == "approved" && status["devices"][0]["name"].is_string()
    })
    .await;
    let computer = call(&computer_app, "api_bridge", json!({})).await;
    assert_eq!(computer["phones"][0]["name"], "iPhone");
    let status = call(&phone_app, "api_bridge", json!({})).await;
    assert_ne!(status["devices"][0]["state"], "removed", "paired again");
    assert_eq!(computer["pairing"]["pending"], Value::Null);

    // Memory pressure sheds the bridge first: its Link goes.
    bridge_until(&phone_app, "connected", |status| {
        status["devices"][0]["state"] == "connected"
    })
    .await;
    phone.memory_pressure(ratspeak_host::MemoryPressure::Warning);
    bridge_until(&phone_app, "shed", |status| {
        status["devices"][0]["state"] == "ready"
    })
    .await;

    // Sharing off: the destination goes, and the phone's next page fails cleanly.
    call(
        &computer_app,
        "set_bridge_share",
        json!({ "enabled": false }),
    )
    .await;
    let computer = call(&computer_app, "api_bridge", json!({})).await;
    assert_eq!(computer["serving"], false);
    assert_eq!(computer["pairing"], Value::Null);

    drop(phone_app);
    timeout(Duration::from_secs(30), phone.stop())
        .await
        .unwrap();
}
