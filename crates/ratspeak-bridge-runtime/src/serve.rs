//! The computer's side: `ratspeak.bridge` with `/pair`, `/login` and `/page`,
//! registered only while the page is shared and the network runs. Each
//! handler checks the identity the phone's Link identified with itself.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use ratspeak_api::bridge::BridgePhoneAction;
use ratspeak_api::network::{WayItem, WayKind, WayState};
use ratspeak_bridge::PhoneId;
use ratspeak_bridge::addr::device_address;
use ratspeak_bridge::limits::{LOGIN_CODE_TTL_SECS, MAX_REQUEST, MAX_RESPONSE};
use ratspeak_bridge::page::{
    Action, DeviceFacts, Handled, InterfaceFacts, InterfaceKind, InterfaceState, LoginCodeStore,
    Notice, PageContext, PageServer, PathFacts, action_redirect,
};
use ratspeak_bridge::pairing::PairEvent;
use ratspeak_bridge::wire::{
    self, ErrorCode, LoginReply, LoginRequest, PairReply, PairRequest, PairState,
};
use rns_identity::destination::{AllowPolicy, Destination, ProofStrategy};
use rns_identity::identity::Identity;
use rns_link::link::CloseReason;
use rns_runtime::link_manager::{
    DeferredRequestResponder, DestinationRequest, LinkManager, LinkManagerCommand, RequestOutcome,
};
use rns_transport::messages::{InterfaceStatRpcEntry, TransportMessage};
use tokio::sync::{mpsc, oneshot};

use super::{
    APP_NAME, Bridge, BridgeFeature, BridgeHost, HostAction, HostRefusal, Inner, PageSnapshot,
    add_phone, device_name, now, pair_request,
};

/// Room for a `/page` request: its head and the request's own framing.
const MAX_REQUEST_PACKET: usize = MAX_REQUEST + 128;
const STOP_WAIT: Duration = Duration::from_secs(5);

/// The registered destination while the page is shared.
pub(super) struct Serving {
    commands: mpsc::Sender<LinkManagerCommand>,
    /// Each Link's identified identity, as the manager records it.
    identified: Arc<Mutex<HashMap<[u8; 16], [u8; 16]>>>,
    task: tokio::task::JoinHandle<()>,
}

/// This device's `ratspeak.bridge` destination hash.
pub(super) fn destination_hash(identity: &Identity) -> [u8; 16] {
    Destination::hash_from_name_and_identity(APP_NAME, Some(&identity.hash))
}

/// Registers or unregisters the destination to match the share switch, the
/// profile and the network.
pub(super) async fn refresh<H: BridgeHost>(state: &Arc<H>) {
    let _control = state.bridge().control.lock().await;
    let wants = state.bridge().lock().stored.share && state.allows(BridgeFeature::Serve);
    let handle = state.reticulum().map(|running| running.handle);
    let serving = state.bridge().lock().serving.is_some();
    match (wants, handle, serving) {
        (true, Some(handle), false) => {
            if start(state, &handle).await.is_err() {
                tracing::warn!(reason = "page_not_started", "the device page did not start");
            }
        }
        (false, _, true) | (_, None, true) => stop(state).await,
        _ => return,
    }
    state.bridge().changed(state);
}

async fn start<H: BridgeHost>(
    state: &Arc<H>,
    handle: &rns_runtime::reticulum::ReticulumHandle,
) -> Result<(), String> {
    let identity = state
        .bridge()
        .identity(state)
        .map_err(|error| error.to_string())?;
    let (delivery_tx, delivery_rx) = mpsc::channel(128);
    let mut manager = LinkManager::with_destination(
        handle.transport_tx.clone(),
        delivery_rx,
        &identity,
        APP_NAME,
        identity.get_signing_key(),
    );
    manager.set_link_endpoint_dispatch_handle(handle.link_endpoint_dispatch_handle());
    manager.set_use_implicit_proof(true);
    manager.set_max_request_size(Some(MAX_REQUEST_PACKET));
    let destination = manager
        .destination_mut()
        .ok_or("the destination could not be made")?;
    destination.set_proof_strategy(ProofStrategy::ProveNone);
    destination.set_accepts_links(true);
    // No link stamps in v1.
    destination.set_link_cost(0.0);
    let dest = destination.hash;

    let (commands, command_rx) = mpsc::channel(64);
    let weak = Arc::downgrade(state);
    let registered = [
        manager.register_request_handler(wire::PATH_PAIR, AllowPolicy::AllowAll, None, false, {
            let weak = weak.clone();
            move |request| match weak.upgrade() {
                Some(state) => RequestOutcome::ReplyValue(on_pair(&state, &request).encode()),
                None => RequestOutcome::Drop,
            }
        }),
        manager.register_request_handler(wire::PATH_LOGIN, AllowPolicy::AllowAll, None, false, {
            let weak = weak.clone();
            move |request| match weak.upgrade() {
                Some(state) => RequestOutcome::ReplyValue(on_login(&state, &request).encode()),
                None => RequestOutcome::Drop,
            }
        }),
        manager.register_deferred_request_handler(
            wire::PATH_PAGE,
            AllowPolicy::AllowAll,
            None,
            false,
            MAX_RESPONSE,
            {
                let commands = commands.clone();
                move |request, responder| on_page(&weak, dest, &commands, request, responder)
            },
        ),
    ];
    if registered.contains(&false) {
        return Err("the request handlers could not be registered".into());
    }
    let identified = manager.link_identities_handle();

    let transport = handle.transport_tx.clone();
    transport
        .send(TransportMessage::RegisterDestination {
            hash: dest,
            app_name: APP_NAME.into(),
            delivery_tx: Some(delivery_tx),
        })
        .await
        .map_err(|_| "Reticulum is not running")?;
    transport
        .send(TransportMessage::SetLocalDestinationKey {
            hash: dest,
            public_key: identity.get_public_key(),
        })
        .await
        .map_err(|_| "Reticulum is not running")?;
    let task = ratspeak_common::session::spawn(async move {
        manager.run_with_commands(command_rx).await;
        let _ = transport
            .send(TransportMessage::DeregisterDestination { hash: dest })
            .await;
    });
    state.bridge().lock().serving = Some(Serving {
        commands,
        identified,
        task,
    });
    tracing::info!("device page shared");
    Ok(())
}

/// Unregisters the destination; the caller holds the bridge's control lock.
pub(super) async fn stop<H: BridgeHost + ?Sized>(state: &H) {
    let Some(serving) = state.bridge().lock().serving.take() else {
        return;
    };
    let _ = serving.commands.send(LinkManagerCommand::Shutdown).await;
    let mut task = serving.task;
    if tokio::time::timeout(STOP_WAIT, &mut task).await.is_err() {
        task.abort();
        tracing::warn!(
            reason = "stop_timeout",
            "the device page did not stop in time"
        );
    }
}

/// Closes the Links a removed phone holds.
pub(super) async fn close_links_of<H: BridgeHost + ?Sized>(state: &H, phone: &PhoneId) {
    let (commands, links) = {
        let inner = state.bridge().lock();
        let Some(serving) = inner.serving.as_ref() else {
            return;
        };
        let links: Vec<[u8; 16]> = serving
            .identified
            .lock()
            .map(|links| {
                links
                    .iter()
                    .filter(|(_, identity)| **identity == phone.0)
                    .map(|(link, _)| *link)
                    .collect()
            })
            .unwrap_or_default();
        (serving.commands.clone(), links)
    };
    for link_id in links {
        let _ = commands
            .send(LinkManagerCommand::CloseLink {
                link_id,
                reason: CloseReason::DestinationClosed,
                send_teardown: true,
            })
            .await;
    }
}

fn paired_phone(inner: &Inner, request: &DestinationRequest) -> Option<PhoneId> {
    let phone = PhoneId(request.remote_identity.as_ref()?.hash);
    inner
        .stored
        .phones
        .iter()
        .any(|stored| stored.id == phone)
        .then_some(phone)
}

/// `/pair`: polled; the first request with the window's secret waits for the owner.
fn on_pair<H: BridgeHost>(state: &Arc<H>, request: &DestinationRequest) -> PairReply {
    let Some(identity) = request.remote_identity.as_ref() else {
        return PairReply::Error(ErrorCode::Bad);
    };
    let pair = match PairRequest::from_value(&request.value) {
        Ok(pair) => pair,
        Err(error) => return PairReply::Error(error.code()),
    };
    let phone = PhoneId(identity.hash);
    let now = now();
    let name = device_name();
    let mut inner = state.bridge().lock();
    if paired_phone(&inner, request).is_some() {
        return PairReply::State {
            state: PairState::Approved,
            name,
        };
    }
    let Inner {
        window,
        pending_keys,
        stored,
        identity: own,
        ..
    } = &mut *inner;
    let Some(window) = window.as_mut() else {
        return PairReply::Error(ErrorCode::Closed);
    };
    let (reply, event) = window.submit(phone, &pair, now);
    let announce = match event {
        Some(PairEvent::Requested { phone, name }) => {
            let key = identity.get_public_key();
            pending_keys.insert(phone, key);
            let device_key = own.as_ref().map(Identity::get_public_key);
            Some(pair_request(
                phone,
                &name,
                device_key.as_ref(),
                Some(&key),
                window,
                now,
            ))
        }
        Some(PairEvent::Approved { phone, name }) => {
            add_phone(stored, phone, name, now);
            drop(inner);
            Bridge::save_soon(state);
            state.bridge().changed(state);
            return reply;
        }
        None => None,
    };
    drop(inner);
    if let Some(request) = announce {
        state.pair_requested(&request);
        state.bridge().changed(state);
    }
    reply
}

/// `/login`: a one-time code for Safari, for a paired phone only.
fn on_login<H: BridgeHost + ?Sized>(state: &H, request: &DestinationRequest) -> LoginReply {
    if let Err(error) = LoginRequest::from_value(&request.value) {
        return LoginReply::Error(error.code());
    }
    let mut inner = state.bridge().lock();
    let Some(phone) = paired_phone(&inner, request) else {
        return LoginReply::Error(ErrorCode::Unpaired);
    };
    let code = inner.codes.issue(phone, now());
    LoginReply::Code {
        code: code.0,
        ttl: LOGIN_CODE_TTL_SECS as u32,
    }
}

/// `/page`: one HTTP request from a paired phone, answered off the manager's task.
fn on_page<H: BridgeHost>(
    state: &Weak<H>,
    dest: [u8; 16],
    commands: &mpsc::Sender<LinkManagerCommand>,
    request: DestinationRequest,
    responder: DeferredRequestResponder,
) {
    let Some(state) = state.upgrade() else {
        return;
    };
    let refuse = |responder: DeferredRequestResponder, code: ErrorCode| {
        drop(responder.respond(RequestOutcome::ReplyValue(code.encode())));
    };
    let Some(phone) = paired_phone(&state.bridge().lock(), &request) else {
        return refuse(responder, ErrorCode::Unpaired);
    };
    let head = match wire::page_request_from_value(&request.value) {
        Ok(head) => head.to_vec(),
        Err(error) => return refuse(responder, error.code()),
    };
    let commands = commands.clone();
    ratspeak_common::session::spawn(async move {
        let link = request.link_id;
        let (rtt, attached) =
            tokio::join!(link_rtt(&commands, link), link_interface(&commands, link));
        let view = page_view(&state, rtt, attached).await;
        let (handled, changed) = {
            let mut inner = state.bridge().lock();
            let can_change = inner
                .stored
                .phones
                .iter()
                .any(|stored| stored.id == phone && stored.can_change);
            let Inner {
                sessions, codes, ..
            } = &mut *inner;
            let handled = PageServer::handle(
                &head,
                &mut PageContext {
                    phone,
                    address: device_address(&dest),
                    now: now(),
                    sessions,
                    codes,
                    facts: &view.facts,
                    can_change,
                },
            );
            (handled, sessions.take_changed())
        };
        if changed {
            Bridge::save_soon(&state);
        }
        let response = match handled {
            Handled::Response(response) => response,
            Handled::Action(action) => {
                return act(&state, phone, &view, action, responder).await;
            }
        };
        reply(responder, response);
    });
}

fn reply(responder: DeferredRequestResponder, response: Vec<u8>) {
    if !responder.is_cancelled() {
        let reply = wire::encode(&wire::PageReply::packed(response));
        drop(responder.respond(RequestOutcome::ReplyValue(reply)));
    }
}

/// A checked page action: the rate limit, the phone's own connection, then the host. Each is
/// recorded on the phone's row, whatever came of it.
async fn act<H: BridgeHost>(
    state: &Arc<H>,
    phone: PhoneId,
    view: &PageView,
    action: Action,
    responder: DeferredRequestResponder,
) {
    let (done, attempt) = describe(&action, view);
    let allowed = state.bridge().lock().limits.take(phone, now());
    let decided = if allowed {
        decide(&action, view)
    } else {
        Err(Notice::TooMany)
    };
    let host = state.bridge().page_host.get().cloned();
    let notice = match (decided, host) {
        (Err(notice), _) => notice,
        (Ok(_), None) => Notice::Busy,
        (Ok(HostAction::RestartNetwork), Some(host)) => {
            // The answer goes before the restart begins; the host starts it a moment later.
            reply(responder, action_redirect(Notice::Restarting));
            let outcome = host.act(HostAction::RestartNetwork).await;
            let notice = outcome.map_or_else(refusal, |()| Notice::Restarting);
            record(state, phone, &action, notice, &done, &attempt);
            return;
        }
        (Ok(work), Some(host)) => {
            let notice = done_notice(&action);
            host.act(work).await.map_or_else(refusal, |()| notice)
        }
    };
    record(state, phone, &action, notice, &done, &attempt);
    reply(responder, action_redirect(notice));
}

fn refusal(refusal: HostRefusal) -> Notice {
    match refusal {
        HostRefusal::Busy => Notice::Busy,
        HostRefusal::Failed => Notice::Failed,
    }
}

fn record<H: BridgeHost>(
    state: &Arc<H>,
    phone: PhoneId,
    action: &Action,
    notice: Notice,
    done: &str,
    attempt: &str,
) {
    let verb = action.value();
    let verb = verb.split('.').next().unwrap_or_default();
    tracing::info!(action = verb, outcome = notice.code(), "device page action");
    let text = if notice.done() {
        done.to_owned()
    } else if notice == Notice::Failed {
        format!("{attempt} (failed)")
    } else {
        format!("{attempt} (refused)")
    };
    {
        let mut inner = state.bridge().lock();
        let Some(stored) = inner
            .stored
            .phones
            .iter_mut()
            .find(|stored| stored.id == phone)
        else {
            return;
        };
        stored.last_action = Some(BridgePhoneAction { text, at: now() });
    }
    Bridge::save_soon(state);
    state.bridge().changed(state);
}

fn done_notice(action: &Action) -> Notice {
    match action {
        Action::Announce => Notice::Announced,
        Action::Pause(_) => Notice::Paused,
        Action::Resume(_) => Notice::Resumed,
        Action::Reconnect(_) => Notice::Reconnecting,
        Action::LocalNetwork(true) => Notice::LocalNetworkOn,
        Action::LocalNetwork(false) => Notice::LocalNetworkOff,
        Action::BluetoothPeer(true) => Notice::BluetoothPeerOn,
        Action::BluetoothPeer(false) => Notice::BluetoothPeerOff,
        Action::RestartNetwork => Notice::Restarting,
    }
}

/// What the phone's row says it did, and what it tried when refused.
fn describe(action: &Action, view: &PageView) -> (String, String) {
    let name = action
        .interface()
        .and_then(|id| view.targets.get(id))
        .map(|target| format!(" {}", target.display));
    let name = name.as_deref().unwrap_or("");
    let switch = |what: &str, on: bool| {
        let word = if on { "on" } else { "off" };
        (
            format!("Turned {what} {word}"),
            format!("Turn {what} {word}"),
        )
    };
    match action {
        Action::Announce => ("Announced".into(), "Announce".into()),
        Action::Pause(_) => (format!("Paused{name}"), format!("Pause{name}")),
        Action::Resume(_) => (format!("Resumed{name}"), format!("Resume{name}")),
        Action::Reconnect(_) => (format!("Reconnected{name}"), format!("Reconnect{name}")),
        Action::LocalNetwork(on) => switch("Local Network", *on),
        Action::BluetoothPeer(on) => switch("Bluetooth Peer", *on),
        Action::RestartNetwork => ("Restarted the network".into(), "Restart the network".into()),
    }
}

/// Whether the page may do it, and what the host does: never anything that cuts the connection
/// the phone's Link arrived on.
pub(super) fn decide(action: &Action, view: &PageView) -> Result<HostAction, Notice> {
    let target = |id: &str| -> Result<&Target, Notice> {
        let target = view.targets.get(id).ok_or(Notice::Stale)?;
        if !target.kind.per_interface() {
            return Err(Notice::Stale);
        }
        if target.phone_uses {
            return Err(Notice::OwnConnection);
        }
        // Without the Link's interface the page cannot tell which connection is the phone's.
        if !view.link_known {
            return Err(Notice::Busy);
        }
        Ok(target)
    };
    let named = |target: &Target| (target.name.clone(), target.iface_type.clone());
    let running =
        |state: InterfaceState| matches!(state, InterfaceState::Up | InterfaceState::Connecting);
    let switch = |offered: Option<bool>, on: bool, kind: InterfaceKind| -> Result<(), Notice> {
        if offered.is_none() {
            return Err(Notice::Stale);
        }
        if !on && view.facts.phone_kind == Some(kind) {
            return Err(Notice::OwnConnection);
        }
        if !on && !view.link_known {
            return Err(Notice::Busy);
        }
        Ok(())
    };
    Ok(match action {
        Action::Announce => HostAction::Announce,
        Action::Pause(id) => {
            let target = target(id)?;
            if !running(target.state) {
                return Err(Notice::Stale);
            }
            let (name, iface_type) = named(target);
            HostAction::Pause { name, iface_type }
        }
        Action::Reconnect(id) => {
            let target = target(id)?;
            if !running(target.state) {
                return Err(Notice::Stale);
            }
            let (name, iface_type) = named(target);
            HostAction::Reconnect { name, iface_type }
        }
        Action::Resume(id) => {
            let target = target(id)?;
            if target.state != InterfaceState::Paused {
                return Err(Notice::Stale);
            }
            let (name, iface_type) = named(target);
            HostAction::Resume { name, iface_type }
        }
        Action::LocalNetwork(on) => {
            switch(view.facts.local_network, *on, InterfaceKind::LocalNetwork)?;
            HostAction::LocalNetwork(*on)
        }
        Action::BluetoothPeer(on) => {
            switch(view.facts.bluetooth_peer, *on, InterfaceKind::Bluetooth)?;
            HostAction::BluetoothPeer(*on)
        }
        Action::RestartNetwork => HostAction::RestartNetwork,
    })
}

async fn link_rtt(
    commands: &mpsc::Sender<LinkManagerCommand>,
    link_id: [u8; 16],
) -> Option<Duration> {
    let (result_tx, result_rx) = oneshot::channel();
    commands
        .send(LinkManagerCommand::LinkRtt { link_id, result_tx })
        .await
        .ok()?;
    let seconds = tokio::time::timeout(Duration::from_secs(1), result_rx)
        .await
        .ok()?
        .ok()??;
    Duration::try_from_secs_f64(seconds).ok()
}

/// The interface the phone's Link arrived on: a spawned client's own, not its listener's.
async fn link_interface(
    commands: &mpsc::Sender<LinkManagerCommand>,
    link_id: [u8; 16],
) -> Option<u64> {
    let (result_tx, result_rx) = oneshot::channel();
    commands
        .send(LinkManagerCommand::LinkInterface { link_id, result_tx })
        .await
        .ok()?;
    tokio::time::timeout(Duration::from_secs(1), result_rx)
        .await
        .ok()?
        .ok()?
}

/// One request's view of this computer: what the page shows, and what its buttons name.
pub(super) struct PageView {
    pub(super) facts: DeviceFacts,
    /// Each listed connection by its page id.
    pub(super) targets: HashMap<String, Target>,
    /// The phone's Link and its interface were found.
    pub(super) link_known: bool,
}

/// A listed connection, as `pause_interface` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) name: String,
    pub(super) iface_type: String,
    /// As the page shows it: a public server by its own name.
    pub(super) display: String,
    pub(super) kind: InterfaceKind,
    pub(super) state: InterfaceState,
    pub(super) phone_uses: bool,
}

/// The connections as the Network tab lists them, from the host's model and Reticulum's
/// interfaces; spawned clients and peers count as the connection they belong to.
pub(super) struct Connections {
    pub(super) interfaces: Vec<InterfaceFacts>,
    pub(super) targets: HashMap<String, Target>,
    pub(super) phone_kind: Option<InterfaceKind>,
    pub(super) local_network: Option<bool>,
    pub(super) bluetooth_peer: Option<bool>,
}

pub(super) fn connections(
    snapshot: &PageSnapshot,
    stats: &[InterfaceStatRpcEntry],
    attached: Option<u64>,
    key: &[u8; 16],
    server_name: &dyn Fn(&str) -> Option<&'static str>,
) -> Connections {
    // The connection a Link's interface belongs to: a spawned client or peer reads as its parent.
    let mut phone_row = attached.and_then(|id| stats.iter().find(|entry| entry.id == id));
    for _ in 0..4 {
        match phone_row
            .and_then(|row| row.parent_id)
            .and_then(|parent| stats.iter().find(|entry| entry.id == parent))
        {
            Some(parent) => phone_row = Some(parent),
            None => break,
        }
    }
    // Bluetooth Peer is matched by its class: a configured section may have any name.
    let is_row = |entry: &InterfaceStatRpcEntry, item: &WayItem| {
        entry.name == item.id || (item.iface_type == "ble_peer" && is_ble_peer_row(entry))
    };
    let top = |item: &WayItem| {
        stats
            .iter()
            .find(|entry| entry.parent_id.is_none() && is_row(entry, item))
    };

    let mut out = Connections {
        interfaces: Vec::new(),
        targets: HashMap::new(),
        phone_kind: None,
        local_network: None,
        bluetooth_peer: None,
    };
    let ways = snapshot
        .status
        .ways
        .iter()
        .map(|way| (way_kind(way.kind), way.items.as_slice()))
        .chain(std::iter::once((
            InterfaceKind::Server,
            snapshot.servers.as_slice(),
        )));
    for (kind, items) in ways {
        for item in items {
            let display = item
                .public_server_id
                .as_deref()
                .and_then(server_name)
                .unwrap_or(&item.name)
                .to_owned();
            let phone_uses = phone_row.is_some_and(|row| is_row(row, item));
            if phone_uses {
                out.phone_kind = Some(kind);
            }
            let state = match item.state {
                WayState::Up => InterfaceState::Up,
                WayState::Pending => InterfaceState::Connecting,
                WayState::Paused => InterfaceState::Paused,
                WayState::Off => InterfaceState::Off,
            };
            let id = page_id(key, &item.iface_type, &item.id);
            let row = top(item);
            out.interfaces.push(InterfaceFacts {
                id: id.clone(),
                name: display.clone(),
                kind,
                state,
                rx: row.map_or(0, |row| row.rx_bytes),
                tx: row.map_or(0, |row| row.tx_bytes),
                phone_uses,
            });
            out.targets.insert(
                id,
                Target {
                    name: item.id.clone(),
                    iface_type: item.iface_type.clone(),
                    display,
                    kind,
                    state,
                    phone_uses,
                },
            );
        }
    }
    if out.phone_kind.is_none() {
        // A connection the list leaves out still guards the switch it belongs to.
        out.phone_kind = phone_row.and_then(|row| {
            let class = row
                .identity
                .as_ref()
                .map(|identity| identity.class_name.as_str());
            if matches!(class, Some("AutoInterface" | "AutoInterfacePeer")) {
                Some(InterfaceKind::LocalNetwork)
            } else if is_ble_peer_row(row) {
                Some(InterfaceKind::Bluetooth)
            } else {
                None
            }
        });
    }
    let status = &snapshot.status;
    let local_on = status
        .ways
        .iter()
        .filter(|way| way.kind == WayKind::Local)
        .flat_map(|way| &way.items)
        .any(|item| matches!(item.state, WayState::Up | WayState::Pending));
    out.local_network = status.local.available.then_some(local_on);
    out.bluetooth_peer = (status.ble.available || status.ble.on).then_some(status.ble.on);
    out
}

fn way_kind(kind: WayKind) -> InterfaceKind {
    match kind {
        WayKind::Tcp => InterfaceKind::Internet,
        WayKind::Ble => InterfaceKind::Bluetooth,
        WayKind::Local => InterfaceKind::LocalNetwork,
        WayKind::Lora => InterfaceKind::Radio,
    }
}

/// A connection's id on the page: keyed, so it carries nothing of the name, and stale once the
/// connection is renamed or the host restarts.
pub(super) fn page_id(key: &[u8; 16], iface_type: &str, name: &str) -> String {
    let mut data = Vec::with_capacity(iface_type.len() + name.len() + 1);
    data.extend_from_slice(iface_type.as_bytes());
    data.push(0);
    data.extend_from_slice(name.as_bytes());
    hex::encode(&rns_crypto::hmac::hmac_sha256(key, &data)[..6])
}

/// What the page shows. An inbound Link's hops and first interface are not exposed by
/// Reticulum's runtime, so the path carries its round trip only.
async fn page_view<H: BridgeHost>(
    state: &Arc<H>,
    rtt: Option<Duration>,
    attached: Option<u64>,
) -> PageView {
    let running = state.reticulum();
    let uptime = running
        .as_ref()
        .map(|running| running.uptime)
        .unwrap_or_default();
    let stats = match &running {
        Some(running) => running
            .handle
            .interface_stats()
            .await
            .map(|stats| stats.interfaces)
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let host = state.bridge().page_host.get().cloned();
    let snapshot = match host {
        Some(host) => host.snapshot().await,
        None => PageSnapshot::default(),
    };
    let mut found = connections(
        &snapshot,
        &stats,
        attached,
        &state.bridge().page_key,
        &|id| state.public_server_name(id),
    );
    if !state.allows(BridgeFeature::LocalNetwork) {
        found.local_network = None;
    }
    if !state.allows(BridgeFeature::BluetoothPeer) {
        found.bluetooth_peer = None;
    }
    let last_announce = snapshot.status.last_announce_at.map(|at| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        now.saturating_sub(Duration::try_from_secs_f64(at).unwrap_or_default())
    });
    PageView {
        facts: DeviceFacts {
            name: device_name(),
            path: Some(PathFacts {
                rtt,
                ..PathFacts::default()
            }),
            uptime,
            interfaces: found.interfaces,
            version: ratspeak_common::display_version().into(),
            last_announce,
            local_network: found.local_network,
            bluetooth_peer: found.bluetooth_peer,
            phone_kind: found.phone_kind,
        },
        targets: found.targets,
        link_known: attached.is_some_and(|id| stats.iter().any(|entry| entry.id == id)),
    }
}

/// Bluetooth Peer's row in transport stats, by its class.
fn is_ble_peer_row(entry: &InterfaceStatRpcEntry) -> bool {
    ratspeak_common::bluetooth_peer::is_ble_peer_interface(
        &entry.name,
        entry
            .identity
            .as_ref()
            .map(|identity| identity.class_name.as_str()),
    )
}
