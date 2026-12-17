//! `ratspeakctl` against a real `ratspeakd`: a call prints its reply, a
//! refusal its reason, `events` prints what happens, and `stop` returns only
//! once the host process has exited.

// Shared with the messaging tests; this one needs only a host and a client.
#[allow(dead_code)]
#[path = "support/hosts.rs"]
mod hosts;

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use ratspeak_ipc_client::{ClientKind, host_running};
use serde_json::Value;

fn ctl(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ratspeakctl"));
    command.arg("--data-dir").arg(root).args(args);
    command
}

async fn run(root: &Path, args: &[&str]) -> Output {
    let mut command = ctl(root, args);
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ratspeakctl_calls_prints_events_and_waits_for_the_host_to_stop() {
    let root = tempfile::tempdir().unwrap();
    let mut daemon = hosts::daemon(root.path());
    hosts::connect(root.path(), ClientKind::NetworkApp).await;
    assert!(
        host_running(root.path()).unwrap(),
        "the probe must see the host's own lock"
    );

    let version = run(root.path(), &["api_version"]).await;
    assert!(version.status.success());
    let reply: Value = serde_json::from_slice(&version.stdout).unwrap();
    assert!(reply["version"].is_string(), "{reply}");

    let unknown = run(root.path(), &["no_such_command"]).await;
    assert_eq!(unknown.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown_command"));

    // Each app that comes or goes changes the clients list.
    let mut events = ctl(root.path(), &["events"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let (lines, received) = mpsc::channel();
    let stdout = events.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = lines.send(line);
        }
    });
    let deadline = tokio::time::Instant::now() + hosts::SETUP;
    loop {
        drop(hosts::connect(root.path(), ClientKind::Messenger).await);
        if received
            .recv_timeout(Duration::from_millis(300))
            .is_ok_and(|line| line.starts_with("host_clients "))
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "no event line");
    }

    let stop = run(root.path(), &["stop"]).await;
    assert!(
        stop.status.success(),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert!(
        !host_running(root.path()).unwrap(),
        "stop returned before the host exited"
    );
    let status = tokio::task::spawn_blocking(move || daemon.0.wait().unwrap())
        .await
        .unwrap();
    assert!(status.success());
    let events = tokio::task::spawn_blocking(move || events.wait().unwrap())
        .await
        .unwrap();
    assert_eq!(events.code(), Some(1), "events ends when the host goes");

    let gone = run(root.path(), &["api_version"]).await;
    assert_eq!(gone.status.code(), Some(1));
}

#[test]
fn ratspeakctl_explains_itself_without_a_host() {
    let root = tempfile::tempdir().unwrap();
    let help = ctl(root.path(), &["help", "set_diagnostic_log"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert_eq!(
        String::from_utf8(help.stdout).unwrap(),
        "set_diagnostic_log -> DiagnosticLog\n  enabled: boolean\n  e.g. ratspeakctl set_diagnostic_log '{\"enabled\":false}'\n"
    );
    let commands = ctl(root.path(), &["commands"]).output().unwrap();
    let commands = String::from_utf8(commands.stdout).unwrap();
    assert!(commands.lines().any(|name| name == "api_version"));
    let usage = ctl(root.path(), &[]).output().unwrap();
    assert_eq!(usage.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&usage.stderr).contains("Usage:"));
}
