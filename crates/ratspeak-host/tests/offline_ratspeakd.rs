//! `ratspeakd --offline` as Ratspeak launches it on a computer: a full host
//! displaces it, it ends on its own once no messenger is attached, and Turn
//! off holds until Turn on.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ratspeak_ipc_client::{CallReply, ClientKind, HostClient};
use serde_json::{Value, json};

#[path = "support/hosts.rs"]
mod hosts;
use hosts::{Daemon, connect, set_up};

fn agreed_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let app_dir = if cfg!(target_os = "macos") {
        home.path().join("Library/Application Support")
    } else {
        home.path().join(".local/share")
    }
    .join(ratspeak_ipc::CORE_IDENTIFIER);
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(
        app_dir.join("preferences.json"),
        br#"{"agreement":{"documents":{"terms":"2026-11-22"},"at":1}}"#,
    )
    .unwrap();
    home
}

fn quiet_root(parent: &Path, name: &str) -> PathBuf {
    let root = parent.join(name);
    let config = root.join(".ratspeak/reticulum");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config"),
        "[reticulum]\nenable_transport = False\nshare_instance = No\n\n[stamps]\ndestination_value = 8\ndestination_cost = 6\n\n[interfaces]\n",
    )
    .unwrap();
    root
}

fn ratspeakd(home: &Path, root: &Path, extra: &[&str]) -> Daemon {
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    let log =
        std::fs::File::create(std::env::temp_dir().join(format!("ratspeakd-{name}.log"))).unwrap();
    Daemon(
        Command::new(env!("CARGO_BIN_EXE_ratspeakd"))
            .env("HOME", home)
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env_remove("RATSPEAK_DATA_DIR")
            .env("RATSPEAK_DIAGNOSTICS", "1")
            .env("RUST_LOG", "info")
            .arg("--data-dir")
            .arg(root)
            .args(extra)
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}

/// Its exit code within `within`, or `None` while it still runs.
fn exited_within(daemon: &mut Daemon, within: Duration) -> Option<i32> {
    let deadline = Instant::now() + within;
    loop {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            return Some(status.code().unwrap_or(-1));
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

async fn exits(mut daemon: Daemon, within: Duration) -> Option<i32> {
    tokio::task::spawn_blocking(move || exited_within(&mut daemon, within))
        .await
        .unwrap()
}

async fn prepared(home: &Path, root: &Path) {
    let full = ratspeakd(home, root, &[]);
    let (network, _events) = connect(root, ClientKind::NetworkApp).await;
    set_up(&network, "Alice").await;
    network.shutdown_host("test").await.unwrap();
    assert_eq!(exits(full, Duration::from_secs(20)).await, Some(0));
}

async fn info(client: &HostClient) -> Value {
    let CallReply::Json(info) = client.call("host_info", json!({})).await.unwrap() else {
        panic!("host_info replied with bytes");
    };
    info
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_host_displaces_the_offline_one() {
    let home = agreed_home();
    let root = quiet_root(home.path(), "displace");
    prepared(home.path(), &root).await;
    let offline = ratspeakd(home.path(), &root, &["--offline"]);
    let (messenger, _events) = connect(&root, ClientKind::Messenger).await;
    assert_eq!(info(&messenger).await["mode"], "offline");

    // Turn on: the full host asks the offline one to yield, then takes the lock.
    let _full = ratspeakd(home.path(), &root, &["--wait", "10"]);
    assert_eq!(
        exits(offline, Duration::from_secs(15)).await,
        Some(0),
        "the offline host did not yield"
    );
    let (network, _events) = connect(&root, ClientKind::NetworkApp).await;
    let served = info(&network).await;
    assert!(served.get("mode").is_none(), "{served}");
    assert_eq!(
        ratspeak_ipc::owner::read_owner(&root).unwrap().phase,
        ratspeak_ipc::owner::Phase::Serving
    );
    assert!(
        !ratspeak_ipc::owner::turned_off(&root),
        "a yield is no Turn off"
    );
    network.shutdown_host("test").await.unwrap();
}

// A crashed Ratspeak keeps nothing alive: with no messenger the offline host
// ends 30 s after the last one went (or after it started).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_offline_host_ends_once_no_messenger_is_attached() {
    let home = agreed_home();
    let root = quiet_root(home.path(), "idle");
    prepared(home.path(), &root).await;
    let mut offline = ratspeakd(home.path(), &root, &["--offline"]);
    let (messenger, _events) = connect(&root, ClientKind::Messenger).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(exited_within(&mut offline, Duration::ZERO), None);
    let left = Instant::now();
    drop(messenger);
    let code = exits(offline, Duration::from_secs(45)).await;
    let after = left.elapsed();
    assert_eq!(code, Some(0), "it outlived its messenger");
    assert!(
        after >= Duration::from_secs(25),
        "it ended {after:?} after its messenger"
    );
    assert!(!ratspeak_ipc::host_running(&root).unwrap());
}

// Turn off and Shut down hold on a computer: Core's own launches respect the
// marker until Turn on clears it; any other stop leaves none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_off_holds_until_turn_on() {
    let home = agreed_home();
    let root = quiet_root(home.path(), "turn-off");
    prepared(home.path(), &root).await;
    assert!(
        !ratspeak_ipc::owner::turned_off(&root),
        "a test stop marked it off"
    );
    for reason in ["turn off", "shut_down"] {
        let full = ratspeakd(home.path(), &root, &[]);
        let (network, _events) = connect(&root, ClientKind::NetworkApp).await;
        network.shutdown_host(reason).await.unwrap();
        assert_eq!(exits(full, Duration::from_secs(20)).await, Some(0));
        assert!(ratspeak_ipc::owner::turned_off(&root), "{reason}");

        let refused = ratspeakd(home.path(), &root, &["--adopt", "--core-agreement"]);
        assert_eq!(exits(refused, Duration::from_secs(20)).await, Some(8));
        let supervised = ratspeakd(
            home.path(),
            &root,
            &["--adopt", "--core-agreement", "--supervised"],
        );
        assert_eq!(exits(supervised, Duration::from_secs(20)).await, Some(0));
        assert!(!ratspeak_ipc::host_running(&root).unwrap());
        // The offline host is Ratspeak's, and serves while Core is off.
        assert!(ratspeak_host::offline::probe(&root, true).ok);

        ratspeak_ipc::owner::clear_turned_off(&root).unwrap();
    }
    let on = ratspeakd(home.path(), &root, &["--adopt", "--core-agreement"]);
    let (network, _events) = connect(&root, ClientKind::NetworkApp).await;
    network.shutdown_host("test").await.unwrap();
    assert_eq!(exits(on, Duration::from_secs(20)).await, Some(0));
    assert!(!ratspeak_ipc::owner::turned_off(&root));
}

#[test]
fn offline_runs_take_no_adoption_or_agreement() {
    let home = agreed_home();
    let runs: [&[&str]; 4] = [
        &["--offline", "--adopt"],
        &["--offline", "--core-agreement"],
        &["--offline", "--supervised"],
        &["--probe"],
    ];
    for extra in runs {
        let status = Command::new(env!("CARGO_BIN_EXE_ratspeakd"))
            .env("HOME", home.path())
            .args(extra)
            .arg("--data-dir")
            .arg(home.path().join("profile"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(2), "{extra:?}");
    }
    assert!(!home.path().join("profile").exists());
}
