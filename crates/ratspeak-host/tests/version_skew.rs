//! API version skew with two real builds: an app one API version ahead of the host,
//! and one behind it, each told which app to update, and nothing working
//! half way. The other build comes from an older commit, so these tests are
//! ignored unless pointed at it:
//!
//! ```text
//! git worktree add --detach <dir>/ratspeak-core <a commit at API 0.2>
//! (cd <dir>/ratspeak-core && cargo build -p ratspeak-host --bins)
//! RATSPEAK_OLD_RATSPEAKD=<target>/debug/ratspeakd \
//! RATSPEAK_OLD_RATSPEAKCTL=<target>/debug/ratspeakctl \
//!   cargo test -p ratspeak-host --test version_skew -- --ignored
//! ```
//!
//! The worktree needs the trusted crates beside it, as `../rsReticulum` etc.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use ratspeak_ipc::{API_VERSION, Update};
use ratspeak_ipc_client::{ClientError, ClientKind, HostClient, HostLink, HostState, LinkEvent};
use tokio::time::{Instant, timeout};

#[path = "support/hosts.rs"]
#[allow(dead_code)]
mod hosts;
use hosts::{Daemon, SETUP, daemon};

fn old_build(var: &str) -> PathBuf {
    let path = PathBuf::from(
        std::env::var_os(var).unwrap_or_else(|| panic!("set {var} to the older build")),
    );
    assert!(path.is_file(), "{var}: {} is not a file", path.display());
    path
}

/// `ratspeakd --version`-free probe: the older host's API is whatever its
/// welcome says, which the client reports in its rejection.
fn old_daemon(root: &std::path::Path) -> Daemon {
    Daemon(
        Command::new(old_build("RATSPEAK_OLD_RATSPEAKD"))
            .arg("--data-dir")
            .arg(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

/// Today's apps against a host from the API before theirs: the host is the
/// one to update, said at connect and by the app's link, and no call runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs RATSPEAK_OLD_RATSPEAKD from an older commit"]
async fn todays_apps_on_an_older_host_ask_for_a_network_update() {
    let root = tempfile::tempdir().unwrap();
    let _host = old_daemon(root.path());
    let endpoint = ratspeak_ipc::Endpoint::for_data_root(root.path());
    let deadline = Instant::now() + SETUP;
    let error = loop {
        match HostClient::connect(&endpoint, ClientKind::Messenger, "test").await {
            Err(ClientError::Rejected(error)) => break error,
            Err(_) => assert!(Instant::now() < deadline, "the older host never came up"),
            Ok(_) => panic!("an older host admitted an app on API {API_VERSION}"),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(error.code, ratspeak_ipc_client::codes::VERSION_MISMATCH);
    assert_eq!(error.update, Some(Update::Network), "{}", error.message);

    for kind in [ClientKind::Messenger, ClientKind::NetworkApp] {
        let (_link, mut events) = HostLink::start(endpoint.clone(), kind, "test");
        timeout(SETUP, async {
            loop {
                match events.recv().await.expect("link ended") {
                    LinkEvent::State(HostState::VersionMismatch { update, .. }) => {
                        assert_eq!(update, Update::Network, "{kind:?}");
                        return;
                    }
                    LinkEvent::State(HostState::Ready { .. }) => {
                        panic!("{kind:?} came up on an older host")
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{kind:?}'s link never reported the mismatch"));
    }
}

/// An app from the API before today's host: it is the one to update, and the
/// host serves it nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs RATSPEAK_OLD_RATSPEAKCTL from an older commit"]
async fn an_older_app_on_todays_host_is_told_to_update_itself() {
    let root = tempfile::tempdir().unwrap();
    let _host = daemon(root.path());
    let endpoint = ratspeak_ipc::Endpoint::for_data_root(root.path());
    let deadline = Instant::now() + SETUP;
    while HostClient::connect(&endpoint, ClientKind::Cli, "test")
        .await
        .is_err()
    {
        assert!(Instant::now() < deadline, "the host never came up");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let output = Command::new(old_build("RATSPEAK_OLD_RATSPEAKCTL"))
        .arg("--data-dir")
        .arg(root.path())
        .arg("host_info")
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "an older app was served: {said}");
    assert!(
        said.contains(&format!("API {API_VERSION}")),
        "the refusal names the host's API: {said}"
    );
    assert!(
        !said.contains("\"identity\""),
        "host_info answered an older app: {said}"
    );
}
