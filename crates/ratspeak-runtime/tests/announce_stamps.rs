//! With `[stamps] stamp_destinations` on, every announce Ratspeak emits carries
//! a destination stamp and link cost that an enforcing upstream node accepts,
//! and the stamps persist in the Reticulum storage directory.
//!
//! The stamper policy is process-wide, so this binary holds one test.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use bytes::Bytes;
use ratspeak_runtime::lxmf::{self, AnnounceBuildError, LxmfManager};
use rns_identity::announce::AnnounceData;
use rns_identity::identity::Identity;
use rns_runtime::lifecycle::ShutdownSignal;
use rns_transport::messages::{OutboundRequest, TransportMessage};
use tokio::sync::mpsc;

const COST: f64 = 8.0;
const DELIVERY_LINK_COST: f64 = 3.25;
const DEFAULT_LR_COST: f64 = 12.5;
const WAIT: Duration = Duration::from_secs(90);

struct UpstreamNode {
    child: Child,
    lines: std::sync::mpsc::Receiver<String>,
    port: u16,
}

impl Drop for UpstreamNode {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_enforcing_node(config_dir: &std::path::Path) -> UpstreamNode {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/announce_stamps/enforcing_node.py");
    let python = std::env::var("PYTHON").unwrap_or_else(|_| "python3".to_string());
    let mut child = Command::new(python)
        .arg(script)
        .arg(config_dir)
        .arg(COST.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start upstream Reticulum");
    let stdout = child.stdout.take().unwrap();
    let (tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    // Upstream logs to stdout too; protocol lines are "ready" and JSON records.
    // The node binds port 0 and reports the port it got, so a parallel test can't take it first.
    let port = loop {
        let line = lines
            .recv_timeout(Duration::from_secs(30))
            .expect("upstream node did not start");
        if let Some(port) = line.strip_prefix("ready ") {
            break port.parse().expect("upstream node port");
        }
    };
    child.stdin.as_mut().unwrap().flush().unwrap();
    UpstreamNode { child, lines, port }
}

/// The announce's destination hash, after checking its stamp and link cost.
fn assert_stamped(raw: &[u8], link_cost: f64) -> [u8; 16] {
    let (header, offset) = rns_wire::header::PacketHeader::unpack(raw).unwrap();
    let announce = AnnounceData::unpack(&raw[offset..], header.flags.context_flag).unwrap();
    announce.validate(&header.destination_hash).unwrap();
    let check = announce.check_stamp(&header.destination_hash, COST);
    assert!(check.validated, "announce stamp does not meet the cost");
    assert_eq!(check.lr_cost, Some(link_cost));
    header.destination_hash
}

/// Poll a non-blocking build until its destination stamp is ready.
async fn build(mut f: impl FnMut() -> Result<Vec<u8>, AnnounceBuildError>) -> Vec<u8> {
    let deadline = Instant::now() + WAIT;
    loop {
        match f() {
            Ok(raw) => return raw,
            Err(AnnounceBuildError::StampPending) | Err(AnnounceBuildError::Coalesced) => {
                assert!(Instant::now() < deadline, "stamp generation did not finish");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(AnnounceBuildError::TooLarge(size)) => panic!("announce too large: {size}"),
            Err(AnnounceBuildError::Failed(error)) => panic!("announce build failed: {error}"),
        }
    }
}

async fn next_announce(rx: &mut mpsc::Receiver<TransportMessage>) -> Vec<u8> {
    tokio::time::timeout(WAIT, async {
        loop {
            match rx.recv().await.expect("transport closed") {
                TransportMessage::Outbound(request)
                | TransportMessage::OutboundAttached { request, .. } => {
                    return request.raw.to_vec();
                }
                _ => {}
            }
        }
    })
    .await
    .expect("no announce was emitted")
}

fn new_manager(root: &std::path::Path) -> LxmfManager {
    lxmf::initialize_storage_namespace(root).unwrap();
    LxmfManager::load_or_create(root, None, None).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn stamped_announces_are_accepted_by_an_enforcing_upstream_node() {
    if std::env::var("SKIP_PYTHON_INTEROP").as_deref() == Ok("1") {
        eprintln!("SKIP_PYTHON_INTEROP=1: the upstream check did not run");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let node = start_enforcing_node(&work.path().join("upstream"));
    let port = node.port;

    let rns_dir = work.path().join("rns");
    std::fs::create_dir_all(&rns_dir).unwrap();
    std::fs::write(
        rns_dir.join("config"),
        format!(
            "[reticulum]\n  enable_transport = no\n  share_instance = no\n\n\
             [stamps]\n  stamp_destinations = yes\n  destination_cost = {COST}\n  destination_value = {COST}\n\n\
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

    // Delivery broadcast, delivery path response and propagation node.
    let app_root = work.path().join("app");
    let mut mgr = new_manager(&app_root);
    mgr.load_stored_destination_stamps();
    let delivery = build(|| mgr.create_coordinated_announce_packet()).await;
    assert_eq!(
        assert_stamped(&delivery, DELIVERY_LINK_COST),
        mgr.lxmf_dest_hash
    );
    let path_response = build(|| mgr.create_path_response_announce_packet(Some(&[7; 16]))).await;
    assert_stamped(&path_response, DELIVERY_LINK_COST);
    let propagation = build(|| mgr.create_propagation_announce_packet()).await;
    assert_eq!(
        assert_stamped(&propagation, DELIVERY_LINK_COST),
        mgr.propagation_dest_hash
    );

    // Generated stamps are stored where Reticulum keeps them, and a restarted
    // runtime announces with them without generating again.
    let stamps_dir = rns_dir.join("storage").join("stamps");
    for hash in [mgr.lxmf_dest_hash, mgr.propagation_dest_hash] {
        assert!(
            stamps_dir
                .join(format!("{}.dstamp", hex::encode(hash)))
                .is_file()
        );
    }
    let delivery_hash = mgr.lxmf_dest_hash;
    drop(mgr);
    let mut restarted = new_manager(&app_root);
    restarted.load_stored_destination_stamps();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let reloaded = restarted
        .create_coordinated_announce_packet()
        .expect("a stored stamp is used immediately");
    assert_eq!(assert_stamped(&reloaded, DELIVERY_LINK_COST), delivery_hash);

    let mut announces = vec![
        (delivery_hash, "lxmf.delivery", reloaded),
        (
            restarted.propagation_dest_hash,
            "lxmf.propagation",
            propagation,
        ),
    ];

    // Channel hub.
    let (hub_tx, mut hub_rx) = mpsc::channel(256);
    let db_dir = work.path().join("hub-db");
    std::fs::create_dir_all(&db_dir).unwrap();
    let pool = ratspeak_runtime::db::init_pool(&db_dir).unwrap();
    ratspeak_runtime::db::init_schema(&pool).unwrap();
    let operator = Identity::new();
    let _hub = ratspeak_runtime::channel_hub::ChannelHubHandle::start(
        hub_tx,
        Identity::new(),
        ratspeak_runtime::channel_hub::ChannelHubConfig::default(),
        operator.hash,
        ratspeak_runtime::channel_hub::HubStore::new(pool, hex::encode(operator.hash)),
        Arc::new(ratspeak_common::NoopEmitter),
        shutdown.clone(),
        std::sync::Weak::new(),
    )
    .await
    .unwrap();
    let hub = next_announce(&mut hub_rx).await;
    announces.push((assert_stamped(&hub, DEFAULT_LR_COST), "rrc.hub", hub));

    // LXST telephony.
    #[cfg(feature = "lxst-voice")]
    {
        let (voice_tx, mut voice_rx) = mpsc::channel(256);
        let parts = lxst_telephony::TelephonyService::registered_with_config(
            voice_tx,
            &restarted.identity,
            lxst_telephony::TelephonyServiceConfig {
                announce_on_start: false,
                announce_interval: None,
                ..Default::default()
            },
            lxst_telephony::TelephonyServiceChannelConfig::default(),
        )
        .unwrap();
        tokio::spawn(parts.service.run());
        parts
            .control_tx
            .send(lxst_telephony::TelephonyControl::Announce)
            .await
            .unwrap();
        let voice = next_announce(&mut voice_rx).await;
        announces.push((
            assert_stamped(&voice, DEFAULT_LR_COST),
            "lxst.telephony",
            voice,
        ));
    }

    // The enforcing node records each one with its stamp value and link cost.
    // Reticulum only emits announces for destinations registered with it.
    for (hash, app_name, _) in &announces {
        let (hash, app_name) = (*hash, *app_name);
        rns.transport_tx
            .send(TransportMessage::RegisterDestination {
                hash,
                app_name: app_name.to_string(),
                delivery_tx: None,
            })
            .await
            .unwrap();
    }
    let mut pending: HashMap<[u8; 16], Vec<u8>> = announces
        .into_iter()
        .map(|(hash, _, raw)| (hash, raw))
        .collect();
    let deadline = Instant::now() + WAIT;
    while !pending.is_empty() {
        assert!(
            Instant::now() < deadline,
            "upstream did not accept announces for {:?}",
            pending.keys().map(hex::encode).collect::<Vec<_>>()
        );
        for (hash, raw) in &pending {
            let _ = rns
                .transport_tx
                .send(TransportMessage::Outbound(OutboundRequest {
                    raw: Bytes::from(raw.clone()),
                    destination_hash: *hash,
                }))
                .await;
        }
        let until = Instant::now() + Duration::from_secs(2);
        while let Ok(line) = node
            .lines
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            let Ok(record) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            let hash: [u8; 16] = hex::decode(record["destination"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap();
            if pending.remove(&hash).is_some() {
                let expected_cost =
                    if hash == delivery_hash || hash == restarted.propagation_dest_hash {
                        DELIVERY_LINK_COST
                    } else {
                        DEFAULT_LR_COST
                    };
                assert!(record["stamp_value"].as_f64().unwrap() >= COST);
                assert_eq!(record["link_cost"].as_f64(), Some(expected_cost));
            }
        }
    }
    shutdown.trigger();
}
