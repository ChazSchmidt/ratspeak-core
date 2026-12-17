//! Ratspeak's Direct Links carry the link request stamp a destination's
//! announced link cost asks for, searched off the LXMF tick.
//!
//! The stamp policy is process-wide, so this binary holds one test.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lxmf_core::message_api::DeliveryMethod;
use ratspeak_runtime::lxmf::{self, LxmfManager};
use rns_identity::destination::Destination;
use rns_identity::identity::Identity;
use rns_transport::actor::TransportActor;
use rns_transport::messages::{PathTableRpcEntry, TransportMessage};
use rns_transport::stamps::StampPolicy;
use tokio::sync::mpsc;

const DELIVERY_LINK_COST: f64 = 3.25;
// The default lr_cost: a request stamped at it gets in, an unstamped one practically never.
const UNSTAMPED_COST: f64 = 12.5;

struct Responder {
    hash: [u8; 16],
    public_key: [u8; 64],
    received: mpsc::UnboundedReceiver<(Vec<u8>, [u8; 16])>,
}

/// An LXMF delivery destination on the same Transport that enforces link
/// request stamps at `link_cost`.
async fn start_responder(
    transport_tx: &mpsc::Sender<TransportMessage>,
    link_cost: f64,
) -> Responder {
    let identity = Identity::new();
    let (event_tx, event_rx) = mpsc::channel(64);
    let mut manager = rns_runtime::link_manager::LinkManager::with_destination(
        transport_tx.clone(),
        event_rx,
        &identity,
        "lxmf.delivery",
        identity.get_signing_key(),
    );
    manager.destination_mut().unwrap().set_link_cost(link_cost);
    manager
        .set_ordinary_packet_proof_strategy(rns_identity::destination::ProofStrategy::ProveAll)
        .unwrap();
    let (packet_tx, received) = mpsc::unbounded_channel();
    manager.set_link_packet_channel(packet_tx).unwrap();
    let hash = Destination::hash_from_name_and_identity("lxmf.delivery", Some(&identity.hash));
    transport_tx
        .send(TransportMessage::RegisterDestination {
            hash,
            app_name: "lxmf.delivery".into(),
            delivery_tx: Some(event_tx),
        })
        .await
        .unwrap();
    tokio::spawn(manager.run());
    Responder {
        hash,
        public_key: identity.get_public_key(),
        received,
    }
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn route(hash: [u8; 16], lr_cost: f64) -> PathTableRpcEntry {
    let now = now();
    {
        let mut entry = PathTableRpcEntry::default();
        entry.hash = hash;
        entry.timestamp = now;
        entry.via = None;
        entry.hops = 1;
        entry.expires = now + 600.0;
        entry.value = Some(0.0);
        entry.used = 0.0;
        entry.lr_cost = Some(lr_cost);
        entry.interface = "local".into();
        entry.interface_id = 1;
        entry.interface_mode = rns_transport::constants::InterfaceMode::Full;
        entry.interface_role = rns_transport::messages::InterfaceRole::Normal;
        entry
    }
}

fn queue_direct(mgr: &mut LxmfManager, dest: [u8; 16], content: &str) -> String {
    let signed = mgr
        .create_message(&hex::encode(dest), content, "", DeliveryMethod::Direct)
        .unwrap();
    let stamp = signed.generate_recipient_stamp().unwrap();
    let message = signed.finalize(stamp).unwrap();
    let id = hex::encode(message.message_id());
    mgr.router.try_send(message).unwrap();
    id
}

/// Tick every 20 ms until a step for `id` matches, failing if one tick takes
/// longer than `max_tick`.
async fn tick_until(
    mgr: &mut LxmfManager,
    id: &str,
    steps: &[&str],
    within: Duration,
    max_tick: Duration,
) -> &'static str {
    let deadline = Instant::now() + within;
    loop {
        let started = Instant::now();
        let results = mgr.tick();
        assert!(
            started.elapsed() < max_tick,
            "tick blocked for {:?}",
            started.elapsed()
        );
        if let Some((_, step)) = results
            .iter()
            .find(|(msg, step)| msg == id && steps.contains(step))
        {
            return step;
        }
        assert!(
            Instant::now() < deadline,
            "no {steps:?} step for {id} in {within:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn pending(mgr: &LxmfManager, id: &str) -> Option<lxmf_core::message_api::LxMessage> {
    mgr.router
        .pending_outbound
        .iter()
        .find(|message| hex::encode(message.message_id()) == id)
        .cloned()
}

#[tokio::test(flavor = "multi_thread")]
async fn direct_links_carry_announced_link_request_stamps_without_blocking_the_tick() {
    let configure = |stamp_lrs: bool| {
        rns_runtime::destination_stamper::configure(
            StampPolicy {
                lr_stamps_enforced: true,
                stamp_lrs,
                lr_stamp_timeout: 2.0,
                ..StampPolicy::default()
            },
            None,
        );
    };
    configure(true);
    let (actor, transport_tx) = TransportActor::new();
    tokio::spawn(actor.run());
    let work = tempfile::tempdir().unwrap();
    lxmf::initialize_storage_namespace(work.path()).unwrap();
    let mut mgr = LxmfManager::load_or_create(work.path(), None, None).unwrap();
    mgr.router.set_transport(transport_tx.clone());

    let mut stamped = start_responder(&transport_tx, DELIVERY_LINK_COST).await;
    // An unstamped key meets 3.25 about one time in ten.
    let mut unstamped = start_responder(&transport_tx, UNSTAMPED_COST).await;
    // Announces 0 but enforces UNSTAMPED_COST, so only a stamped request gets in.
    let mut zero = start_responder(&transport_tx, UNSTAMPED_COST).await;
    let slow = Identity::new();
    let slow_hash = Destination::hash_from_name_and_identity("lxmf.delivery", Some(&slow.hash));
    for (hash, key) in [
        (stamped.hash, stamped.public_key),
        (unstamped.hash, unstamped.public_key),
        (zero.hash, zero.public_key),
        (slow_hash, slow.get_public_key()),
    ] {
        mgr.known_identities.insert(hex::encode(hash), key);
    }
    mgr.replace_route_hops_from_path_table(&[
        route(stamped.hash, DELIVERY_LINK_COST),
        route(unstamped.hash, UNSTAMPED_COST),
        route(zero.hash, 0.0),
        // Python's LINK_COST_CAP: no search finishes inside the timeout.
        route(slow_hash, 40.0),
    ]);

    // An enforcing destination accepts the stamped request and the message.
    let id = queue_direct(&mut mgr, stamped.hash, "stamped");
    let step = tick_until(
        &mut mgr,
        &id,
        &["delivered", "failed", "routing"],
        Duration::from_secs(20),
        Duration::from_millis(500),
    )
    .await;
    assert_eq!(step, "delivered");
    assert!(stamped.received.try_recv().is_ok());

    // A destination that announced cost 0 gets an unstamped request (Link.py),
    // not one stamped at lr_cost.
    let id = queue_direct(&mut mgr, zero.hash, "zero");
    let step = tick_until(
        &mut mgr,
        &id,
        &["delivered", "failed", "routing"],
        Duration::from_secs(30),
        Duration::from_millis(500),
    )
    .await;
    assert_eq!(step, "routing");
    assert!(zero.received.try_recv().is_err());

    // While a cost-40 search runs the tick keeps running and no Link is open;
    // when lr_stamp_timeout ends it, the never-activated Link counts as closed
    // and the message waits for its next attempt.
    let id = queue_direct(&mut mgr, slow_hash, "slow");
    let search_started = Instant::now();
    tick_until(
        &mut mgr,
        &id,
        &["link_establishing"],
        Duration::from_secs(1),
        Duration::from_millis(200),
    )
    .await;
    let mut ticks = 0;
    while search_started.elapsed() < Duration::from_millis(1500) {
        let started = Instant::now();
        mgr.tick();
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(
            mgr.link_delivery
                .as_ref()
                .unwrap()
                .direct_link_snapshot(slow_hash)
                .is_none()
        );
        ticks += 1;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(ticks > 20, "tick loop stalled during the search: {ticks}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        mgr.tick();
        let message = pending(&mgr, &id).expect("message stays queued");
        if message.next_delivery_attempt > now() && message.path_request_retried {
            assert_eq!(message.delivery_attempts, 1);
            assert_eq!(message.state, lxmf_core::constants::MessageState::Outbound);
            break;
        }
        assert!(Instant::now() < deadline, "stamp search did not time out");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        mgr.link_delivery
            .as_ref()
            .unwrap()
            .direct_link_snapshot(slow_hash)
            .is_none()
    );

    // With stamp_lrs off the request is unstamped, the enforcing destination
    // ignores it, and the establishment timeout sends the message back to
    // path discovery instead of failing it.
    configure(false);
    let id = queue_direct(&mut mgr, unstamped.hash, "unstamped");
    let step = tick_until(
        &mut mgr,
        &id,
        &["delivered", "failed", "routing"],
        Duration::from_secs(30),
        Duration::from_millis(500),
    )
    .await;
    assert_eq!(step, "routing");
    let message = pending(&mgr, &id).expect("message stays queued");
    assert_eq!(message.method, DeliveryMethod::Direct);
    assert!(unstamped.received.try_recv().is_err());
}
