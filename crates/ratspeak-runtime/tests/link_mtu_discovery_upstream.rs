//! A Direct Link from Ratspeak to an upstream LXMF peer over TCP confirms an
//! MTU above the base, and a 200 KiB attachment arrives over it.
//!
//! `reticulum::init` sets process-wide state, so this binary holds one test.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use lxmf_core::message::LxMessageDraft;
use lxmf_core::message_api::DeliveryMethod;
use ratspeak_runtime::lxmf::{self, LxmfManager};
use rns_runtime::lifecycle::ShutdownSignal;
use rns_transport::messages::{TransportQuery, TransportQueryResponse};

const WAIT: Duration = Duration::from_secs(45);
const ATTACHMENT_BYTES: usize = 200 * 1024;

struct UpstreamPeer {
    child: Child,
    lines: std::sync::mpsc::Receiver<String>,
}

impl Drop for UpstreamPeer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_peer(config_dir: &std::path::Path, port: u16) -> (UpstreamPeer, [u8; 16], [u8; 64]) {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/link_mtu_discovery/lxmf_peer.py");
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".to_string());
    let mut child = Command::new(python)
        .arg(script)
        .arg(config_dir)
        .arg(port.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start upstream LXMF peer");
    let stdout = child.stdout.take().unwrap();
    let (tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    child.stdin.as_mut().unwrap().flush().unwrap();
    let peer = UpstreamPeer { child, lines };
    loop {
        let line = peer
            .lines
            .recv_timeout(Duration::from_secs(30))
            .expect("upstream peer did not start");
        if let Some(rest) = line.strip_prefix("ready ") {
            let (hash, key) = rest.split_once(' ').unwrap();
            let hash = hex::decode(hash).unwrap().try_into().unwrap();
            let key = hex::decode(key).unwrap().try_into().unwrap();
            return (peer, hash, key);
        }
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_link_to_an_upstream_peer_confirms_the_tcp_mtu_and_carries_an_attachment() {
    if std::env::var("SKIP_PYTHON_INTEROP").as_deref() == Ok("1") {
        eprintln!("SKIP_PYTHON_INTEROP=1: the upstream check did not run");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let port = free_port();
    let (peer, peer_hash, peer_key) = start_peer(&work.path().join("upstream"), port);

    let rns_dir = work.path().join("rns");
    std::fs::create_dir_all(&rns_dir).unwrap();
    std::fs::write(
        rns_dir.join("config"),
        format!(
            "[reticulum]\n  enable_transport = no\n  share_instance = no\n\n\
             [stamps]\n  destination_value = 8\n  destination_cost = 8\n  pr_value = 8\n  pr_cost = 8\n\n\
             [interfaces]\n  [[upstream]]\n    type = TCPClientInterface\n    enabled = yes\n    \
             target_host = 127.0.0.1\n    target_port = {port}\n"
        ),
    )
    .unwrap();
    let shutdown = ShutdownSignal::new();
    let rns = rns_runtime::reticulum::init(
        Some(rns_dir.to_str().unwrap()),
        Some(work.path().join("sockets")),
        shutdown.clone(),
        Arc::new(AtomicBool::new(true)),
    )
    .await
    .unwrap();

    let deadline = Instant::now() + WAIT;
    let entries = loop {
        if let Some(TransportQueryResponse::PathTable(entries)) =
            rns.query_transport(TransportQuery::GetPathTable).await
            && entries.iter().any(|entry| entry.hash == peer_hash)
        {
            break entries;
        }
        assert!(
            Instant::now() < deadline,
            "no announce from the upstream peer"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };

    let app_root = work.path().join("app");
    lxmf::initialize_storage_namespace(&app_root).unwrap();
    let mut mgr = LxmfManager::load_or_create(&app_root, None, None).unwrap();
    mgr.router.set_transport(rns.transport_tx.clone());
    mgr.set_delivery_timing_owner(rns.clone());
    mgr.known_identities
        .insert(hex::encode(peer_hash), peer_key);
    mgr.replace_route_hops_from_path_table(&entries);

    let attachments = rmpv::Value::Array(vec![rmpv::Value::Array(vec![
        rmpv::Value::from("attachment.bin"),
        rmpv::Value::Binary((0..ATTACHMENT_BYTES).map(|i| (i * 7 % 251) as u8).collect()),
    ])]);
    let mut encoded = Vec::new();
    rmpv::encode::write_value(&mut encoded, &attachments).unwrap();
    let mut draft = LxMessageDraft::new(
        peer_hash,
        mgr.lxmf_dest_hash,
        "",
        "attachment",
        DeliveryMethod::Direct,
    )
    .unwrap();
    draft
        .set_msgpack_field(lxmf_core::constants::FIELD_FILE_ATTACHMENTS, encoded)
        .unwrap();
    let signed = draft
        .sign(&mgr.identity.get_signing_key().unwrap())
        .unwrap();
    let stamp = signed.generate_recipient_stamp().unwrap();
    let message = signed.finalize(stamp).unwrap();
    let id = hex::encode(message.message_id());
    mgr.router.try_send(message).unwrap();

    let expected_mtu = rns
        .next_hop_hardware_mtu(peer_hash)
        .await
        .unwrap()
        .expect("TCP autoconfigures its MTU");
    let deadline = Instant::now() + WAIT;
    let mut link_mtu = None;
    let mut received = None;
    let mut delivered_locally = false;
    while !(delivered_locally && received.is_some()) {
        assert!(
            Instant::now() < deadline,
            "link MTU {link_mtu:?}, received {received:?}, delivered locally {delivered_locally}"
        );
        for (msg, step) in mgr.tick() {
            assert!(!(msg == id && step == "failed"), "Direct delivery failed");
            delivered_locally |= msg == id && step == "delivered";
        }
        while let Ok(line) = peer.lines.try_recv() {
            if let Some(mtu) = line.strip_prefix("link_mtu ") {
                link_mtu = mtu.parse::<u32>().ok();
            } else if let Some(bytes) = line.strip_prefix("delivered ") {
                received = bytes.parse::<usize>().ok();
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(expected_mtu > rns_wire::constants::MTU as u32);
    assert_eq!(link_mtu, Some(expected_mtu));
    assert_eq!(received, Some(ATTACHMENT_BYTES));
    shutdown.trigger();
}
