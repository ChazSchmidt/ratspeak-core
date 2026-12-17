//! Crash safety: at a random moment around each send, Alice's host is killed or
//! her messenger's connection dies, and the messenger retries the send with
//! the same client id, as the app does after `host_unavailable`. Every message
//! reaches Bob, once. The network app holds no send state, so killing it
//! proves nothing more. `RATSPEAK_CRASH_ROUNDS` sets the number of kills (a
//! full run is 100); `RATSPEAK_CRASH_SEED` replays a run.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use ratspeak_ipc_client::api::messaging::{
    ConversationByDestination, Message, SendLxmfArgs, SendMessage, SendOutcome,
};
use ratspeak_ipc_client::{ClientKind, HostClient};
use serde_json::json;
use tokio::time::{Instant, timeout};

#[path = "support/hosts.rs"]
#[allow(dead_code)]
mod hosts;
use hosts::{CALL, Daemon, call, connect, link_over_loopback, ready, set_up};

/// A host whose diagnostics are appended to `log`, which a failure prints.
fn daemon(root: &Path, log: &Path) -> Daemon {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    Daemon(
        Command::new(env!("CARGO_BIN_EXE_ratspeakd"))
            .arg("--data-dir")
            .arg(root)
            .env("RATSPEAK_DIAGNOSTICS", "1")
            .env("RUST_LOG", "info,ratspeak_runtime=debug")
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}

/// A profile whose announces take a cheap stamp: a debug build makes the
/// default value slowly, and a slow CI runner can take minutes.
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

fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(200)..].join("\n")
}

fn env_number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

// xorshift64*, replayable from its seed. Kill moments cluster near the send's
// start, where it is still on its way to the database, and thin out to well
// after it, where it is on the wire.
struct Moments(u64);

impl Moments {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn next_millis(&mut self) -> u64 {
        (self.unit().powi(3) * 250.0) as u64
    }
}

/// Send until the host answers, as the messenger does: a first attempt still
/// running is asked again.
async fn send_until_answered(messenger: &HostClient, send: &SendMessage) -> SendOutcome {
    let deadline = Instant::now() + CALL;
    loop {
        match timeout(CALL, messenger.invoke(send)).await {
            Ok(Ok(outcome)) => return outcome,
            Ok(Err(error)) if error.code == "send_in_progress" && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(Err(error)) => panic!("send failed: {} ({})", error.message, error.code),
            Err(_) => panic!("send did not answer within {CALL:?}"),
        }
    }
}

async fn conversation(client: &HostClient, peer: &str) -> Vec<Message> {
    let command = ConversationByDestination {
        dest_hash: peer.to_owned(),
    };
    timeout(CALL, client.invoke(&command))
        .await
        .expect("conversation did not answer")
        .expect("conversation failed")
}

fn count_by_text(messages: &[Message]) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for message in messages {
        *counts.entry(message.content.as_str()).or_default() += 1;
    }
    counts
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_killed_mid_send_loses_and_repeats_nothing() {
    let rounds = env_number("RATSPEAK_CRASH_ROUNDS").unwrap_or(3);
    let seed = env_number("RATSPEAK_CRASH_SEED").unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64
            | 1
    });
    eprintln!("crash safety: {rounds} rounds, RATSPEAK_CRASH_SEED={seed}");
    let mut moments = Moments(seed);

    let (root_a, root_b) = (quiet_root(), quiet_root());
    let logs = tempfile::tempdir().unwrap();
    let (alice_log, bob_log) = (logs.path().join("alice.log"), logs.path().join("bob.log"));
    let (mut alice, _bob) = (
        daemon(root_a.path(), &alice_log),
        daemon(root_b.path(), &bob_log),
    );
    let (alice_network, _a) = connect(root_a.path(), ClientKind::NetworkApp).await;
    let (bob_network, _b) = connect(root_b.path(), ClientKind::NetworkApp).await;
    let alice_lxmf = set_up(&alice_network, "Alice").await;
    let bob_lxmf = set_up(&bob_network, "Bob").await;
    let alice_identity = call(&alice_network, "api_identity", json!({})).await["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    link_over_loopback(&alice_network, &bob_network).await;
    call(&bob_network, "trigger_announce", json!({})).await;
    drop(alice_network);
    let (bob_messenger, _events) = connect(root_b.path(), ClientKind::Messenger).await;

    let mut texts = Vec::new();
    let mut unanswered = 0;
    for round in 0..rounds {
        let text = format!("crash-safe message {round}");
        let send = SendMessage {
            args: SendLxmfArgs {
                dest_hash: bob_lxmf.clone(),
                content: text.clone(),
                title: None,
                delivery_method: None,
                client_msg_id: Some(format!("out_{:032x}", u128::from(seed) + u128::from(round))),
                identity_hash: Some(alice_identity.clone()),
                renderer: None,
                thread: None,
            },
        };
        let host_dies = moments.unit() < 2.0 / 3.0;
        let (messenger, _events) = connect(root_a.path(), ClientKind::Messenger).await;
        let attempt = send.clone();
        let first = tokio::spawn(async move { messenger.invoke(&attempt).await });
        tokio::time::sleep(Duration::from_millis(moments.next_millis())).await;
        let first = if host_dies {
            alice.0.kill().unwrap();
            alice.0.wait().unwrap();
            let first = first.await.unwrap().ok();
            alice = daemon(root_a.path(), &alice_log);
            first
        } else {
            // The connection goes with the task; the host keeps the call.
            first.abort();
            first.await.ok().and_then(Result::ok)
        };

        let (network, _n) = connect(root_a.path(), ClientKind::NetworkApp).await;
        ready(&network, "Alice").await;
        let (messenger, _events) = connect(root_a.path(), ClientKind::Messenger).await;
        let retried = send_until_answered(&messenger, &send).await;
        assert!(retried.msg_id.is_some(), "round {round}: {retried:?}");
        match first {
            Some(first) => assert_eq!(
                first.msg_id, retried.msg_id,
                "round {round}: an answered send is the message the retry finds"
            ),
            None => unanswered += 1,
        }
        texts.push(text);
    }
    eprintln!("crash safety: {unanswered} of {rounds} sends lost their answer");
    if rounds >= 20 {
        assert!(
            (1..rounds).contains(&unanswered),
            "kills should land both before and after a send is answered"
        );
    }

    // Kills strand sends anywhere from the queue to the wire; each restart
    // sends them again, and Bob drops what he already has.
    let (network, _n) = connect(root_a.path(), ClientKind::NetworkApp).await;
    let (alice_messenger, _events) = connect(root_a.path(), ClientKind::Messenger).await;
    let deadline = Instant::now() + Duration::from_secs(90 + 2 * rounds);
    let mut announced: Option<Instant> = None;
    loop {
        if announced.is_none_or(|at| at.elapsed() > Duration::from_secs(10)) {
            call(&bob_network, "trigger_announce", json!({})).await;
            call(&network, "trigger_announce", json!({})).await;
            announced = Some(Instant::now());
        }
        let received = conversation(&bob_messenger, &alice_lxmf).await;
        let sent = conversation(&alice_messenger, &bob_lxmf).await;
        let arrived = texts
            .iter()
            .all(|text| received.iter().any(|message| &message.content == text));
        let settled = sent.iter().all(|message| message.state == "delivered");
        if arrived && settled {
            let received = count_by_text(&received);
            let sent = count_by_text(&sent);
            for text in &texts {
                assert_eq!(received[text.as_str()], 1, "Bob has {text:?} once");
                assert_eq!(sent[text.as_str()], 1, "Alice has {text:?} once");
            }
            break;
        }
        if Instant::now() >= deadline {
            let alice_status = call(&network, "api_network_status", json!({})).await;
            let bob_status = call(&bob_network, "api_network_status", json!({})).await;
            eprintln!("Alice's network: {alice_status}\nBob's network: {bob_status}");
            eprintln!(
                "Alice's host:\n{}\n\nBob's host:\n{}",
                tail(&alice_log),
                tail(&bob_log)
            );
        }
        assert!(
            Instant::now() < deadline,
            "lost: Bob has {:?}; Alice's states {:?}",
            count_by_text(&received),
            sent.iter()
                .map(|message| (&message.content, &message.state))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
