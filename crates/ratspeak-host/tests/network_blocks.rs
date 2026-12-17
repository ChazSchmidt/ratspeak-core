//! A contact's network block or lift lands on the identity it was asked for,
//! even when that identity's runtime stops or a switch overtakes it.

use std::sync::Arc;

use ratspeak_host::{Reply, config::DashboardConfig, db, dispatch, state::AppState};
use rns_transport::messages::{TransportMessage, TransportQuery, TransportQueryResponse};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const PEER: &str = "cccccccccccccccccccccccccccccccc";
const SPAM: &str = "dddddddddddddddddddddddddddddddd";

#[derive(Default)]
struct Events(std::sync::Mutex<Vec<String>>);

impl ratspeak_common::Emitter for Events {
    fn try_emit(&self, event: &str, _payload: Value) -> Result<(), ratspeak_common::EmitError> {
        self.0.lock().unwrap().push(event.to_string());
        Ok(())
    }
}

impl Events {
    fn saw(&self, event: &str) -> bool {
        self.0.lock().unwrap().iter().any(|name| name == event)
    }
}

/// Identities A (active) and B, each blocking SPAM.
struct Fixture {
    state: Arc<AppState>,
    events: Arc<Events>,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        ratspeak_runtime::lxmf::initialize_storage_namespace(dir.path()).unwrap();
        let pool = db::init_pool(dir.path()).unwrap();
        db::init_schema(&pool).unwrap();
        for identity in [A, B] {
            db::save_identity(&pool, identity, identity, "", "");
            db::block_contact(&pool, SPAM, "Spam", identity);
        }
        db::set_active_identity(&pool, A).unwrap();
        let events = Arc::new(Events::default());
        let state = Arc::new(AppState::new(
            DashboardConfig::new(dir.path().to_owned()),
            pool,
            events.clone(),
        ));
        Self {
            state,
            events,
            _dir: dir,
        }
    }

    async fn call(&self, name: &str, args: Value) -> Value {
        match dispatch(self.state.clone(), name, json!({ "args": args })).await {
            Ok(Reply::Json(value) | Reply::Held(value, _)) => value,
            Ok(Reply::Binary(_)) => panic!("{name} answered in bytes"),
            Err(error) => panic!("{name}: {}", error.message),
        }
    }

    async fn switch_to(&self, identity: &str) {
        let _transition = self.state.identity_switch_lock.lock().await;
        db::set_active_identity(&self.state.db, identity).unwrap();
        self.state.bump_identity_session_generation();
    }
}

/// A network runtime for `state` whose transport is the returned channel.
async fn network_runtime(
    state: &AppState,
    root: &std::path::Path,
) -> (
    rns_runtime::reticulum::ReticulumHandle,
    mpsc::Receiver<TransportMessage>,
) {
    std::fs::write(
        root.join("config"),
        "[reticulum]\nshare_instance = No\nenable_transport = No\n[interfaces]\n",
    )
    .unwrap();
    let mut manager = ratspeak_host::rns::RnsManager::init(
        root.to_str().unwrap(),
        Some(root.join("cache")),
        Arc::new(std::sync::atomic::AtomicBool::new(true)),
    )
    .await
    .unwrap();
    let network = manager.handle.clone();
    let (transport, queries) = mpsc::channel(4);
    manager.handle.transport_tx = transport;
    *state.rns.write().unwrap() = Some(manager);
    (network, queries)
}

/// The next query on a test transport, and where its answer goes.
async fn next_query(
    queries: &mut mpsc::Receiver<TransportMessage>,
) -> (TransportQuery, oneshot::Sender<TransportQueryResponse>) {
    match queries.recv().await {
        Some(TransportMessage::Rpc { query, response_tx }) => (query, response_tx),
        _ => panic!("no network query"),
    }
}

/// Answers every query until the transport is quiet; the identities lifted.
async fn answer_all(
    queries: &mut mpsc::Receiver<TransportMessage>,
    identity_of: impl Fn([u8; 16]) -> [u8; 16],
) -> Vec<[u8; 16]> {
    let mut lifted = Vec::new();
    while let Ok(Some(TransportMessage::Rpc { query, response_tx })) =
        tokio::time::timeout(std::time::Duration::from_millis(500), queries.recv()).await
    {
        let response = match query {
            TransportQuery::ResolveIdentityHash { input } => {
                TransportQueryResponse::HashResult(Some(identity_of(input)))
            }
            TransportQuery::UnblackholeIdentity { hash } => {
                lifted.push(hash);
                TransportQueryResponse::OptBoolResult(Some(true))
            }
            _ => TransportQueryResponse::BlackholeList(Vec::new()),
        };
        let _ = response_tx.send(response);
    }
    lifted
}

fn spam_identity(_: [u8; 16]) -> [u8; 16] {
    [0x42; 16]
}

// A block whose network block its runtime never took, because the runtime
// stopped, waits as a pending network block of its identity; and no
// blackhole list is published that the network did not send.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_its_runtime_could_not_take_waits_as_a_pending_network_block() {
    const NEW: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    for stopped in ["before the block", "before the list"] {
        let fixture = Fixture::new();
        let root = tempfile::tempdir().unwrap();
        let (network, mut queries) = network_runtime(&fixture.state, root.path()).await;
        let block = fixture.call(
            "block_contact",
            json!({ "hash": NEW, "escalate_to_blackhole": true }),
        );
        let transport = async {
            let (query, answer) = next_query(&mut queries).await;
            assert!(matches!(query, TransportQuery::ResolveIdentityHash { .. }));
            let _ = answer.send(TransportQueryResponse::HashResult(Some([0x42; 16])));
            let (query, answer) = next_query(&mut queries).await;
            assert!(matches!(query, TransportQuery::BlackholeIdentity { .. }));
            if stopped == "before the list" {
                let _ = answer.send(TransportQueryResponse::OptBoolResult(Some(true)));
                let (query, _unanswered) = next_query(&mut queries).await;
                assert!(matches!(query, TransportQuery::GetBlackholedIdentities));
            }
            // The runtime stops: nothing more is answered.
        };
        let (reply, ()) = tokio::join!(block, transport);
        network.shutdown.trigger();
        assert!(db::is_blocked(&fixture.state.db, NEW, A), "{stopped}");
        assert!(
            !fixture.events.saw("blackhole_update"),
            "{stopped}: a list the network never sent"
        );
        if stopped == "before the block" {
            assert_eq!(reply["blackhole_pending"], true);
            assert!(
                db::list_pending_blackholes_for_identity(&fixture.state.db, A)
                    .iter()
                    .any(|row| row.dest_hash == NEW),
                "the network block was lost"
            );
        }
    }
}

// An unblock whose runtime restarted under it lifts its network block
// through the identity's live runtime.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unblock_whose_runtime_restarted_lifts_through_the_live_one() {
    let fixture = Fixture::new();
    let (first_root, second_root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (first, mut first_queries) = network_runtime(&fixture.state, first_root.path()).await;
    let unblock = fixture.call(
        "unblock_contact",
        json!({ "hash": SPAM, "also_remove_blackhole": true }),
    );
    let restart = async {
        let (query, answer) = next_query(&mut first_queries).await;
        assert!(matches!(query, TransportQuery::ResolveIdentityHash { .. }));
        let _ = answer.send(TransportQueryResponse::HashResult(Some([0x42; 16])));
        let (query, unanswered) = next_query(&mut first_queries).await;
        assert!(matches!(query, TransportQuery::UnblackholeIdentity { .. }));
        // The runtime restarts under the same identity and session.
        let held = fixture.state.identity_switch_lock.lock_routine().await;
        first.shutdown.trigger();
        drop(unanswered);
        drop(first_queries);
        let (second, mut second_queries) =
            network_runtime(&fixture.state, second_root.path()).await;
        drop(held);
        let lifted = answer_all(&mut second_queries, spam_identity).await;
        second.shutdown.trigger();
        lifted
    };
    let (reply, lifted) = tokio::join!(unblock, restart);
    assert!(
        lifted.contains(&[0x42; 16]),
        "the live runtime was never asked"
    );
    assert_eq!(reply["unblackholed"], true);
    assert!(db::pending_network_lifts(&fixture.state.db, A).is_empty());
    assert!(fixture.events.saw("contact_unblocked"));
}

// An unblock that a switch overtakes while its runtime stops still unblocks
// the identity's rows, tells the next session nothing, and lifts the network
// block once that identity's runtime is up again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unblock_overtaken_by_a_switch_lifts_its_network_block_later() {
    let fixture = Fixture::new();
    let (first_root, later_root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (first, mut queries) = network_runtime(&fixture.state, first_root.path()).await;
    let unblock = fixture.call(
        "unblock_contact",
        json!({ "hash": SPAM, "also_remove_blackhole": true }),
    );
    let switch = async {
        let (query, answer) = next_query(&mut queries).await;
        assert!(matches!(query, TransportQuery::ResolveIdentityHash { .. }));
        let _ = answer.send(TransportQueryResponse::HashResult(Some([0x42; 16])));
        let (query, unanswered) = next_query(&mut queries).await;
        assert!(matches!(query, TransportQuery::UnblackholeIdentity { .. }));
        let transition = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            fixture.state.identity_switch_lock.lock(),
        )
        .await
        .expect("the unblock held the lifecycle lock across a network query");
        db::set_active_identity(&fixture.state.db, B).unwrap();
        fixture.state.bump_identity_session_generation();
        first.shutdown.trigger();
        drop(unanswered);
        drop(queries);
        *fixture.state.rns.write().unwrap() = None;
        drop(transition);
    };
    let (reply, ()) = tokio::join!(unblock, switch);
    assert_eq!(reply["unblackholed"], false);
    assert_eq!(db::pending_network_lifts(&fixture.state.db, A), [SPAM]);
    for event in [
        "contact_unblocked",
        "contacts_update",
        "peers_updated",
        "peer_removed",
    ] {
        assert!(
            !fixture.events.saw(event),
            "{event} reached the next session"
        );
    }
    // A comes back with a runtime of its own.
    fixture.switch_to(A).await;
    let (later, mut later_queries) = network_runtime(&fixture.state, later_root.path()).await;
    let apply = ratspeak_runtime::blackhole::apply_pending_network_lifts(&fixture.state, A);
    let ((), lifted) = tokio::join!(apply, answer_all(&mut later_queries, spam_identity));
    later.shutdown.trigger();
    assert!(!db::is_blocked(&fixture.state.db, SPAM, A));
    assert!(db::is_blocked(&fixture.state.db, SPAM, B));
    assert!(
        lifted.contains(&[0x42; 16]),
        "the network block was never lifted"
    );
    assert!(db::pending_network_lifts(&fixture.state.db, A).is_empty());
}

// A block made after an unblock whose network lift is still pending keeps
// that lift from undoing it later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_cancels_a_pending_network_lift_of_the_same_contact() {
    let fixture = Fixture::new();
    assert!(db::queue_pending_network_lift(&fixture.state.db, A, SPAM));
    assert!(db::queue_pending_network_lift(&fixture.state.db, A, PEER));
    fixture
        .call(
            "block_contact",
            json!({ "hash": SPAM, "escalate_to_blackhole": false }),
        )
        .await;
    assert_eq!(db::pending_network_lifts(&fixture.state.db, A), [PEER]);
}

// A block made while its identity's pending network lifts are applied is
// not undone by them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_made_while_pending_lifts_apply_is_not_undone() {
    let fixture = Fixture::new();
    let root = tempfile::tempdir().unwrap();
    // Two unblocks whose runtime stopped before their network lifts.
    db::unblock_contact(&fixture.state.db, SPAM, A);
    assert!(db::queue_pending_network_lift(&fixture.state.db, A, PEER));
    assert!(db::queue_pending_network_lift(&fixture.state.db, A, SPAM));
    let identity_of = |dest: [u8; 16]| dest.map(|byte| !byte);
    let (network, mut queries) = network_runtime(&fixture.state, root.path()).await;
    let apply = ratspeak_runtime::blackhole::apply_pending_network_lifts(&fixture.state, A);
    let answer = async {
        let mut lifted = Vec::new();
        let mut blocked = false;
        while let Ok(Some(TransportMessage::Rpc { query, response_tx })) =
            tokio::time::timeout(std::time::Duration::from_millis(500), queries.recv()).await
        {
            if !blocked {
                // The user blocks the second contact while the first is lifted.
                fixture
                    .call(
                        "block_contact",
                        json!({ "hash": SPAM, "escalate_to_blackhole": false }),
                    )
                    .await;
                blocked = true;
            }
            let response = match query {
                TransportQuery::ResolveIdentityHash { input } => {
                    TransportQueryResponse::HashResult(Some(identity_of(input)))
                }
                TransportQuery::UnblackholeIdentity { hash } => {
                    lifted.push(hash);
                    TransportQueryResponse::OptBoolResult(Some(true))
                }
                _ => TransportQueryResponse::BlackholeList(Vec::new()),
            };
            let _ = response_tx.send(response);
        }
        lifted
    };
    let ((), lifted) = tokio::join!(apply, answer);
    network.shutdown.trigger();
    assert!(
        lifted.contains(&identity_of([0xcc; 16])),
        "the other lift was not applied"
    );
    assert!(
        !lifted.contains(&identity_of([0xdd; 16])) && !lifted.contains(&[0xdd; 16]),
        "a block made during the lifts was undone"
    );
    assert!(db::is_blocked(&fixture.state.db, SPAM, A));
    assert!(db::pending_network_lifts(&fixture.state.db, A).is_empty());
}

// An unblock that retries its network lift through the identity's restarted
// runtime holds the lifecycle lock only to read that runtime: a switch never
// waits on the retry, whose lift then waits for the identity it was asked
// for and whose events reach no window.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unblock_retrying_its_network_lift_holds_no_lifecycle_lock() {
    let fixture = Fixture::new();
    let (first_root, second_root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (first, mut first_queries) = network_runtime(&fixture.state, first_root.path()).await;
    let unblock = fixture.call(
        "unblock_contact",
        json!({ "hash": SPAM, "also_remove_blackhole": true }),
    );
    let switch = async {
        let (query, answer) = next_query(&mut first_queries).await;
        assert!(matches!(query, TransportQuery::ResolveIdentityHash { .. }));
        let _ = answer.send(TransportQueryResponse::HashResult(Some([0x42; 16])));
        let (query, unanswered) = next_query(&mut first_queries).await;
        assert!(matches!(query, TransportQuery::UnblackholeIdentity { .. }));
        // The runtime restarts under the same identity before the retry.
        let held = fixture.state.identity_switch_lock.lock_routine().await;
        first.shutdown.trigger();
        drop(unanswered);
        drop(first_queries);
        let (second, mut second_queries) =
            network_runtime(&fixture.state, second_root.path()).await;
        drop(held);
        let (_retry, pending) = next_query(&mut second_queries).await;
        let transition = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            fixture.state.identity_switch_lock.lock(),
        )
        .await
        .expect("the unblock held the lifecycle lock across its retried network query");
        db::set_active_identity(&fixture.state.db, B).unwrap();
        fixture.state.bump_identity_session_generation();
        second.shutdown.trigger();
        drop(pending);
        drop(second_queries);
        *fixture.state.rns.write().unwrap() = None;
        drop(transition);
    };
    let (reply, ()) = tokio::join!(unblock, switch);
    assert_eq!(reply["unblackholed"], false);
    assert!(!db::is_blocked(&fixture.state.db, SPAM, A));
    assert!(db::is_blocked(&fixture.state.db, SPAM, B));
    assert_eq!(db::pending_network_lifts(&fixture.state.db, A), [SPAM]);
    assert!(db::pending_network_lifts(&fixture.state.db, B).is_empty());
    assert!(
        !fixture.events.saw("contact_unblocked"),
        "contact_unblocked reached the next session"
    );
}

// A block made while an unblock's network lift waits on a stopped runtime
// keeps the network block: the unblock's retry neither lifts it nor leaves
// it pending.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_block_made_before_an_unblock_retries_its_lift_is_not_undone() {
    let fixture = Fixture::new();
    let (first_root, second_root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (first, mut first_queries) = network_runtime(&fixture.state, first_root.path()).await;
    let unblock = fixture.call(
        "unblock_contact",
        json!({ "hash": SPAM, "also_remove_blackhole": true }),
    );
    let block_and_restart = async {
        let (query, answer) = next_query(&mut first_queries).await;
        assert!(matches!(query, TransportQuery::ResolveIdentityHash { .. }));
        let _ = answer.send(TransportQueryResponse::HashResult(Some([0x42; 16])));
        let (query, unanswered) = next_query(&mut first_queries).await;
        assert!(matches!(query, TransportQuery::UnblackholeIdentity { .. }));
        // The user blocks the contact again while the lift waits.
        fixture
            .call(
                "block_contact",
                json!({ "hash": SPAM, "escalate_to_blackhole": false }),
            )
            .await;
        let held = fixture.state.identity_switch_lock.lock_routine().await;
        first.shutdown.trigger();
        drop(unanswered);
        drop(first_queries);
        let (second, mut second_queries) =
            network_runtime(&fixture.state, second_root.path()).await;
        drop(held);
        let lifted = answer_all(&mut second_queries, spam_identity).await;
        second.shutdown.trigger();
        lifted
    };
    let (reply, lifted) = tokio::join!(unblock, block_and_restart);
    assert!(lifted.is_empty(), "the unblock undid a block made since");
    assert_eq!(reply["unblackholed"], false);
    assert!(db::is_blocked(&fixture.state.db, SPAM, A));
    assert!(db::pending_network_lifts(&fixture.state.db, A).is_empty());
}

// Every block and unblock reaches the call service, which turns blocked
// callers away before they ring.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocks_and_unblocks_reach_the_call_service() {
    let fixture = Fixture::new();
    let told = || {
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            fixture.state.call_access_wake.notified(),
        )
    };
    fixture
        .call(
            "block_contact",
            json!({ "hash": PEER, "escalate_to_blackhole": false }),
        )
        .await;
    told()
        .await
        .expect("a block the call service never heard of");
    fixture
        .call(
            "unblock_contact",
            json!({ "hash": PEER, "also_remove_blackhole": false }),
        )
        .await;
    told()
        .await
        .expect("an unblock the call service never heard of");
}
