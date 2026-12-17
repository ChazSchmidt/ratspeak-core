//! The device page's actions end to end on throwaway profiles: a computer (`ratspeakd`) hosting
//! a TCP server the phone's tunnel host connects to, and Safari, played by a smoltcp client in
//! the tunnel, posting the page's forms. Without "Can change settings" the page has no buttons
//! and a post is refused; with it, the page announces, pauses and resumes a second connection,
//! turns Local Network on and off, refuses to pause the connection the phone's Link uses, and
//! restarts the network, after which the page loads again.

use std::net::Ipv6Addr;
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
use hosts::{call, connect, daemon, free_port, link_over_loopback, set_up};

#[path = "support/safari.rs"]
mod safari;

const PAGE: Duration = Duration::from_secs(40);
const WAIT: Duration = Duration::from_secs(60);

/// A profile with no interfaces but `extra`, whose announces take a cheap stamp.
fn root(extra: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join(".ratspeak/reticulum");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config"),
        format!(
            "[reticulum]\nenable_transport = False\nshare_instance = No\n\n[stamps]\ndestination_value = 8\ndestination_cost = 6\n\n[interfaces]\n{extra}"
        ),
    )
    .unwrap();
    root
}

/// A paused Local Network of its own, on loopback with a group and ports of its own, so turning
/// it on reaches no other machine on this network.
fn private_local_network() -> String {
    format!(
        "  [[Test LAN]]\n    type = AutoInterface\n    enabled = no\n    group_id = rsbridgetest{}\n    devices = lo0, lo\n    discovery_port = {}\n    data_port = {}\n",
        std::process::id(),
        free_port(),
        free_port()
    )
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

async fn next_event(events: &mut Receiver<Incoming>, name: &str) -> Value {
    timeout(WAIT, async {
        loop {
            match events.recv().await {
                Some(Incoming::Event(event)) if event.name == name => return event.payload,
                Some(_) => {}
                None => panic!("the event stream ended"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {name} within {WAIT:?}"))
}

async fn bridge_until(client: &HostClient, what: &str, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let status = call(client, "api_bridge", json!({})).await;
        if done(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "never {what}: {status}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

struct Safari<'a> {
    tunnel: &'a ratspeak_host::bridge::TunnelPort,
    address: Ipv6Addr,
    cookie: String,
}

impl Safari<'_> {
    async fn get(&self, target: &str) -> safari::Response {
        let head = format!(
            "GET {target} HTTP/1.1\r\nHost: [{}]\r\nUser-Agent: Safari\r\nCookie: {}\r\n\r\n",
            self.address, self.cookie
        );
        safari::fetch(self.tunnel, self.address, &head, PAGE).await
    }

    /// The page, once `done` holds for it.
    async fn page_until(&self, what: &str, done: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let page = self.get("/").await;
            if page.status == 200 && done(&page.body) {
                return page.body;
            }
            assert!(Instant::now() < deadline, "never {what}: {}", page.body);
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Posts a button's form, as Safari does from the page.
    async fn post(&self, token: &str, action: &str) -> safari::Response {
        let body = format!("t={token}&a={action}");
        let head = format!(
            "POST /action HTTP/1.1\r\nHost: [{0}]\r\nOrigin: http://[{0}]\r\nSec-Fetch-Site: same-origin\r\nCookie: {1}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {2}\r\n\r\n{body}",
            self.address,
            self.cookie,
            body.len()
        );
        safari::fetch(self.tunnel, self.address, &head, PAGE).await
    }

    /// Posts and expects the redirect back with `notice`.
    async fn act(&self, token: &str, action: &str, notice: &str) {
        let reply = self.post(token, action).await;
        assert_eq!(reply.status, 303, "{action}: {}", reply.head);
        assert_eq!(
            reply.header("Location"),
            Some(format!("/?n={notice}").as_str()),
            "{action}"
        );
    }
}

fn token(page: &str) -> String {
    let at = page.find("name=\"t\" value=\"").expect("a form") + "name=\"t\" value=\"".len();
    page[at..].split('"').next().unwrap().to_owned()
}

/// The page's row for the connection the app calls `name`.
fn row<'a>(page: &'a str, name: &str) -> &'a str {
    let label = format!("\"m\">{name}<small>");
    let at = page
        .find(&label)
        .unwrap_or_else(|| panic!("no {name} in {page}"));
    let start = page[..at].rfind("<li").unwrap();
    let end = at + page[at..].find("</li>").unwrap();
    &page[start..end]
}

fn row_id(row: &str) -> String {
    row["<li id=\"i-".len()..]
        .split('"')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_with_can_change_settings_acts_from_the_page() {
    let (computer_root, phone_root) = (root(&private_local_network()), root(""));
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
    link_over_loopback(&phone_app, &computer_app).await;
    call(
        &computer_app,
        "add_tcp_server",
        json!({ "args": { "name": "Spare", "listen_ip": "127.0.0.1", "listen_port": free_port() } }),
    )
    .await;

    // Pair and log in, as Open page does.
    let opened = call(&computer_app, "open_bridge_pairing", json!({})).await;
    let qr = opened["text"].as_str().unwrap().to_owned();
    let address = device_address(&PairingCode::parse(&qr).unwrap().dest_hash);
    bridge_until(&computer_app, "serving", |status| status["serving"] == true).await;
    timeout(
        WAIT,
        phone_app.call("pair_bridge_device", json!({ "qr": qr })),
    )
    .await
    .unwrap()
    .unwrap();
    let request = next_event(&mut computer_events, "bridge_pair_request").await;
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
    let computer = call(&computer_app, "api_bridge", json!({})).await;
    let phone_id = computer["phones"][0]["phone_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(computer["phones"][0]["can_change"], false, "off by default");
    assert_eq!(computer["phones"][0]["last_action"], Value::Null);
    let tunnel = phone.state.bridge.tunnel();
    let login = call(
        &phone_app,
        "bridge_page_login",
        json!({ "deviceId": device_id }),
    )
    .await;
    let target = login["url"]
        .as_str()
        .unwrap()
        .strip_prefix(&format!("http://[{address}]"))
        .unwrap()
        .to_owned();
    let head = format!("GET {target} HTTP/1.1\r\nHost: [{address}]\r\n\r\n");
    let redirect = safari::fetch(tunnel, address, &head, PAGE).await;
    assert_eq!(redirect.status, 303, "{}", redirect.head);
    let safari = Safari {
        tunnel,
        address,
        cookie: redirect
            .header("Set-Cookie")
            .and_then(|cookie| cookie.split(';').next())
            .unwrap()
            .to_owned(),
    };

    // Without Can change settings: every connection, one row each, and no buttons.
    let page = safari
        .page_until("both servers listed", |page| page.contains(">Spare<"))
        .await;
    assert!(page.contains(
        "Changes are off for this iPhone. Turn on Can change settings for it on this computer."
    ));
    assert!(!page.contains("<button") && !page.contains("<form"));
    let loopback = row(&page, "Loopback");
    assert_eq!(
        page.matches(">Loopback<small>").count(),
        1,
        "the server, never its clients"
    );
    assert!(loopback.contains("Server · Connected"), "{loopback}");
    assert!(row(&page, "Test LAN").contains("Local Network · Paused"));
    for internal in [
        "relay",
        "Relay",
        "Client on",
        "TCPServerInterface",
        "127.0.0.1",
    ] {
        assert!(!page.contains(internal), "{internal}");
    }
    let refused = safari.post("AAAAAAAAAAAAAAAAAAAAAA", "announce").await;
    assert_eq!((refused.status, refused.reset), (403, false));
    assert!(refused.body.contains("Changes are off"));

    // Turned on at the computer.
    let status = call(
        &computer_app,
        "set_bridge_phone_access",
        json!({ "phoneId": phone_id, "canChange": true }),
    )
    .await;
    assert_eq!(status["phones"][0]["can_change"], true);
    let page = safari
        .page_until("buttons", |page| page.contains("<button"))
        .await;
    let token = token(&page);
    let loopback = row(&page, "Loopback");
    assert!(
        !loopback.contains("<button"),
        "nothing pauses the phone's own"
    );
    let loopback_id = row_id(loopback);
    let spare = row(&page, "Spare");
    let spare_id = row_id(spare);
    assert!(
        spare.contains(&format!("value=\"pause.{spare_id}\"")),
        "{spare}"
    );
    assert!(page.contains("value=\"local.on\">Turn on<"), "{page}");

    safari.act(&token, "announce", "an").await;
    let computer = bridge_until(&computer_app, "the announce recorded", |status| {
        status["phones"][0]["last_action"]["text"] == "Announced"
    })
    .await;
    assert!(computer["phones"][0]["last_action"]["at"].as_u64().unwrap() > 0);

    // The connection the phone's Link uses is refused, posted or not, and the Link stays.
    safari
        .act(&token, &format!("pause.{loopback_id}"), "own")
        .await;
    let page = safari.get("/?n=own").await;
    assert_eq!(page.status, 200);
    assert!(
        page.body
            .contains("This is the connection your iPhone uses to reach this page.")
    );
    assert!(row(&page.body, "Loopback").contains("Server · Connected"));
    bridge_until(&computer_app, "the refusal recorded", |status| {
        status["phones"][0]["last_action"]["text"] == "Pause Loopback (refused)"
    })
    .await;
    safari.act(&token, "pause.0123456789ab", "st").await;

    // Pause and resume the second server.
    safari.act(&token, &format!("pause.{spare_id}"), "pa").await;
    let page = safari
        .page_until("Spare paused", |page| {
            row(page, "Spare").contains("Server · Paused")
        })
        .await;
    assert!(row(&page, "Spare").contains(&format!("value=\"resume.{spare_id}\"")));
    safari
        .act(&token, &format!("resume.{spare_id}"), "re")
        .await;
    safari
        .page_until("Spare back", |page| {
            row(page, "Spare").contains("Server · Connected")
        })
        .await;

    // Local Network on and off.
    safari.act(&token, "local.on", "l1").await;
    safari
        .page_until("Local Network on", |page| {
            page.contains("Local Network</dt><dd>On") && page.contains("value=\"local.off\"")
        })
        .await;
    safari.act(&token, "local.off", "l0").await;
    safari
        .page_until("Local Network off", |page| {
            page.contains("Local Network</dt><dd>Off")
        })
        .await;

    // Restart: the redirect comes first, then the network restarts and the page loads again.
    safari.act(&token, "restart", "rs").await;
    bridge_until(&computer_app, "the restart recorded", |status| {
        status["phones"][0]["last_action"]["text"] == "Restarted the network"
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let page = safari
        .page_until("the page after the restart", |page| {
            page.contains(">Loopback<")
        })
        .await;
    assert!(page.contains("Online"));

    // Turned off again, the same session's form is refused.
    call(
        &computer_app,
        "set_bridge_phone_access",
        json!({ "phoneId": phone_id, "canChange": false }),
    )
    .await;
    assert_eq!(safari.post(&token, "announce").await.status, 403);

    drop(phone_app);
    timeout(Duration::from_secs(30), phone.stop())
        .await
        .unwrap();
}
