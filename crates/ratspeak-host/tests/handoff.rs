//! Handed-over connections (Android's binder socket pairs): the host serves
//! an adopted socket for the one kind it was handed over for, and a client
//! reaches it through the process's handoff connector on every connect.
#![cfg(unix)]

use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ratspeak_host::host::{Host, HostOptions, PROFILE_ENTRIES, profile_entries};
use ratspeak_host::server::Server;
use ratspeak_ipc::transport::set_handoff_connector;
use ratspeak_ipc::{OWNER_LOCK_FILE, PROTOCOL};
use ratspeak_ipc_client::{
    CallReply, ClientError, ClientKind, Endpoint, HostClient, HostLink, HostState, codes,
};
use serde_json::json;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(20);

/// What the connector hands over: the host to adopt the other end and the
/// kind it adopts it for, as the network service decides from the caller.
static TARGET: Mutex<Option<(Arc<Server>, ClientKind)>> = Mutex::new(None);
static CONNECTS: Mutex<usize> = Mutex::new(0);
/// Tests that hand over through `TARGET` take turns.
static HANDOVER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn hand_over_as(server: &Arc<Server>, kind: ClientKind) {
    *TARGET.lock().unwrap() = Some((Arc::clone(server), kind));
}

fn install_connector() {
    static INSTALL: std::sync::Once = std::sync::Once::new();
    INSTALL.call_once(|| {
        assert!(set_handoff_connector(Box::new(connect_target)));
    });
}

fn connect_target() -> std::io::Result<std::os::fd::OwnedFd> {
    *CONNECTS.lock().unwrap() += 1;
    let (server, kind) = TARGET
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotConnected))?;
    let (host_end, client_end) = UnixStream::pair()?;
    server.adopt(host_end, kind)?;
    Ok(client_end.into())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_adopted_connection_serves_only_the_kind_it_was_handed_over_for() {
    let _turn = HANDOVER.lock().await;
    install_connector();
    let root = tempfile::tempdir().unwrap();
    let host = Host::start(root.path().to_path_buf(), "test")
        .await
        .unwrap();
    hand_over_as(&host.server, ClientKind::Messenger);

    let (messenger, _events) =
        HostClient::connect(&Endpoint::Handoff, ClientKind::Messenger, "test")
            .await
            .unwrap();
    assert_eq!(messenger.welcome().protocol, PROTOCOL);
    let CallReply::Json(info) = messenger.call("host_info", json!(null)).await.unwrap() else {
        panic!("host_info replied with bytes");
    };
    assert_eq!(info["host_version"], "test");
    let CallReply::Json(clients) = messenger.call("host_clients", json!(null)).await.unwrap()
    else {
        panic!("host_clients replied with bytes");
    };
    assert!(
        clients
            .as_array()
            .unwrap()
            .iter()
            .any(|client| client["kind"] == "messenger" && client["attached"] == true),
        "{clients}"
    );

    for wrong in [ClientKind::NetworkApp, ClientKind::Cli] {
        match HostClient::connect(&Endpoint::Handoff, wrong, "test").await {
            Err(ClientError::Rejected(error)) => assert_eq!(error.code, codes::FORBIDDEN),
            other => panic!("{wrong:?} admitted: {:?}", other.map(|_| ())),
        }
    }

    // The host holds its profile's lock; a handed-over endpoint never reads it.
    assert!(root.path().join(OWNER_LOCK_FILE).exists());
    assert!(
        Endpoint::for_data_root(root.path())
            .host_running(root.path())
            .unwrap()
    );
    assert!(!Endpoint::Handoff.host_running(root.path()).unwrap());

    // A link asks the connector again for each connection.
    let before = *CONNECTS.lock().unwrap();
    let (link, _link_events) = HostLink::start(Endpoint::Handoff, ClientKind::Messenger, "test");
    let mut state = link.subscribe_state();
    timeout(WAIT, async {
        while !matches!(*state.borrow_and_update(), HostState::Ready { .. }) {
            state.changed().await.unwrap();
        }
    })
    .await
    .expect("the link never became ready over a handoff");
    assert!(*CONNECTS.lock().unwrap() > before);

    drop(messenger);
    host.server.request_shutdown();
    let refused = host
        .adopt(UnixStream::pair().unwrap().0, ClientKind::Messenger)
        .unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::NotConnected);
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_keeps_only_its_listed_entries_at_the_data_root() {
    let root = tempfile::tempdir().unwrap();
    let host = Host::start(root.path().to_path_buf(), "test")
        .await
        .unwrap();
    let present = profile_entries(root.path()).unwrap();
    for name in [
        ".ratspeak",
        ".ratspeak-namespace-ready",
        ".ratspeak-namespace-witness",
    ] {
        assert!(present.contains(&name), "{name} missing from {present:?}");
    }
    let Endpoint::Socket(socket) = host.endpoint().clone() else {
        unreachable!("a host binds a socket")
    };
    for entry in std::fs::read_dir(root.path()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(
            PROFILE_ENTRIES.contains(&name)
                || [
                    OWNER_LOCK_FILE,
                    ratspeak_ipc::owner::OWNER_RECORD_FILE,
                    ratspeak_ipc::owner::FAILURE_RECORD_FILE
                ]
                .contains(&name)
                || path == socket,
            "the profile keeps {name} at its root, which a move would leave behind"
        );
    }
    host.stop().await;
}

// No listener: no socket file anywhere a client would look, and apps arrive
// only as connections handed to `adopt`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_without_a_listener_leaves_no_socket_and_serves_handed_over_connections() {
    let _turn = HANDOVER.lock().await;
    install_connector();
    let root = tempfile::tempdir().unwrap();
    let host = Host::start_with_options(
        root.path().to_path_buf(),
        "test",
        ratspeak_host::HostLimits::desktop(),
        HostOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(host.endpoint(), &Endpoint::Handoff);
    let Endpoint::Socket(socket) = Endpoint::for_data_root(root.path()) else {
        unreachable!("unix roots have sockets")
    };
    assert!(
        !socket.exists(),
        "a host without a listener bound {socket:?}"
    );

    hand_over_as(&host.server, ClientKind::Messenger);
    let (messenger, _events) =
        HostClient::connect(&Endpoint::Handoff, ClientKind::Messenger, "test")
            .await
            .unwrap();
    let CallReply::Json(info) = messenger.call("host_info", json!(null)).await.unwrap() else {
        panic!("host_info replied with bytes");
    };
    assert_eq!(info["host_version"], "test");
    assert!(!socket.exists());
    drop(messenger);
    host.stop().await;
}
