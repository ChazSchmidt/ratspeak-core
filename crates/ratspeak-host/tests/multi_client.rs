//! The messenger, the network app and the command line attached to
//! one `ratspeakd` together. A switch made from any of them reaches every
//! one, and each then reads only the new identity's data. The browser stub
//! waits on scoped clients.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use ratspeak_ipc_client::{ClientKind, HostClient, HostLink, HostState, Incoming, LinkEvent};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio::time::timeout;

#[path = "support/hosts.rs"]
#[allow(dead_code)]
mod hosts;
use hosts::{SETUP, call, connect, create_identity, daemon, ready, set_up};

fn contact_card(name: &str) -> (String, String) {
    let identity = rns_identity::identity::Identity::new();
    let lxmf = hex::encode(
        rns_identity::destination::Destination::hash_from_name_and_identity(
            ratspeak_common::LXMF_DELIVERY_APP_NAME,
            Some(&identity.hash),
        ),
    );
    let card = format!(
        "RSCP1:{}:{lxmf}:{}:{}",
        B64URL.encode(name),
        hex::encode(identity.hash),
        B64URL.encode(identity.get_public_key()),
    );
    (card, lxmf)
}

async fn event_where(events: &mut Receiver<Incoming>, name: &str, want: impl Fn(&Value) -> bool) {
    timeout(SETUP, async {
        loop {
            match events.recv().await {
                Some(Incoming::Event(event)) if event.name == name && want(&event.payload) => {
                    return;
                }
                Some(Incoming::Closed) | None => panic!("events ended before {name}"),
                Some(_) => {}
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {name}"))
}

async fn link_on(events: &mut Receiver<LinkEvent>, active: &str) {
    timeout(SETUP, async {
        loop {
            if let LinkEvent::State(HostState::Ready { identity, .. }) =
                events.recv().await.expect("link ended")
                && identity.active.as_deref() == Some(active)
            {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the link never showed {active}"))
}

/// Every attached client hears the switch end on `hash`, then reads only
/// that identity: its own hash, its own contact, never the other's.
async fn all_follow(
    clients: &mut [(&str, &HostClient, &mut Receiver<Incoming>)],
    hash: &str,
    mine: &str,
    theirs: &str,
) {
    for (who, client, events) in clients.iter_mut() {
        event_where(events, "identity_switching", |s| s["hash"] == hash).await;
        event_where(events, "identity_switched", |s| s["hash"] == hash).await;
        let identity = call(client, "api_identity", json!({})).await;
        assert_eq!(identity["hash"], hash, "{who} reads the old identity");
        let contacts = call(client, "api_contacts", json!({})).await.to_string();
        assert!(contacts.contains(mine), "{who} lost the identity's contact");
        assert!(
            !contacts.contains(theirs),
            "{who} sees the other identity's contact"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switch_resyncs_every_attached_app() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join(".ratspeak/reticulum");
    std::fs::create_dir_all(&config).unwrap();
    // Cheap announce stamps: a debug build makes the default value slowly.
    std::fs::write(
        config.join("config"),
        "[reticulum]\nenable_transport = False\nshare_instance = No\n\n[stamps]\ndestination_value = 8\ndestination_cost = 6\n\n[interfaces]\n",
    )
    .unwrap();
    let _host = daemon(root.path());
    let (network, mut network_events) = connect(root.path(), ClientKind::NetworkApp).await;
    set_up(&network, "Ash").await;
    let ash = call(&network, "host_info", json!({})).await["identity"]["active"]
        .as_str()
        .unwrap()
        .to_owned();
    let (messenger, mut messenger_events) = connect(root.path(), ClientKind::Messenger).await;
    let (cli, mut cli_events) = connect(root.path(), ClientKind::Cli).await;
    let (ash_card, ash_contact) = contact_card("Friend of Ash");
    call(
        &messenger,
        "import_contact_card",
        json!({ "payload": ash_card }),
    )
    .await;
    let elm = create_identity(&network, "Elm").await["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    for client in [&network, &messenger, &cli] {
        hosts::subscribed(client).await;
    }
    // The messenger's own link, as the app holds it.
    let endpoint = ratspeak_ipc::Endpoint::for_data_root(root.path());
    let (_link, mut link_events) = HostLink::start(endpoint, ClientKind::Messenger, "test");
    link_on(&mut link_events, &ash).await;

    // Switched from the network app, where people do it.
    call(&network, "switch_identity", json!({ "hash": elm })).await;
    ready(&network, "Elm").await;
    let (elm_card, elm_contact) = contact_card("Friend of Elm");
    call(
        &messenger,
        "import_contact_card",
        json!({ "payload": elm_card }),
    )
    .await;
    link_on(&mut link_events, &elm).await;
    all_follow(
        &mut [
            ("network app", &network, &mut network_events),
            ("messenger", &messenger, &mut messenger_events),
            ("cli", &cli, &mut cli_events),
        ],
        &elm,
        &elm_contact,
        &ash_contact,
    )
    .await;

    // And back from the command line: every app follows it the same way.
    call(&cli, "switch_identity", json!({ "hash": ash })).await;
    ready(&cli, "Ash").await;
    link_on(&mut link_events, &ash).await;
    all_follow(
        &mut [
            ("network app", &network, &mut network_events),
            ("messenger", &messenger, &mut messenger_events),
            ("cli", &cli, &mut cli_events),
        ],
        &ash,
        &ash_contact,
        &elm_contact,
    )
    .await;

    let clients = call(&network, "host_clients", json!({})).await;
    for kind in ["network_app", "messenger", "cli"] {
        assert!(
            clients.to_string().contains(kind),
            "{kind} is not attached: {clients}"
        );
    }
}
