//! The tunnel's side: pairing computers, one Link per computer, and (feature
//! `phone`) the TCP stack Safari's packets reach through
//! [`TunnelPort`]. Links run only over IP interfaces: path requests go out
//! on TCP, Backbone and AutoInterface alone, a first hop on anything else is
//! refused, and so is a Link whose MDU stays at the 500-byte base, since a
//! radio anywhere on the path clamps it there.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use ratspeak_api::bridge::BridgeRoute;
use ratspeak_bridge::addr::device_address;
use ratspeak_bridge::limits::{MAX_DEVICE_NAME, MAX_RESPONSE, MTU, PACKET_QUEUE};
use ratspeak_bridge::page::{Failure, LoginCode, login_url};
use ratspeak_bridge::pairing::{PairingCode, comparison_code, format_comparison_code};
use ratspeak_bridge::wire::{self, ErrorCode, LoginReply, LoginRequest, PairReply, PairRequest};
use rns_identity::identity::Identity;
use rns_runtime::link_session::{
    LinkSession, LinkSessionError, LinkSessionEvent, LinkSessionHandle, RequestOptions,
};
use rns_runtime::reticulum::{LinkConnectOptions, ReticulumHandle};
use rns_transport::messages::{
    InterfaceStatRpcEntry, PathRequestOptions, TransportQuery, TransportQueryResponse,
};
use tokio::sync::mpsc;

use super::{
    BridgeError, BridgeFeature, BridgeHost, BridgeResult, StoredDevice, clean_name, now,
    parse_hash, phone_name,
};

/// Interface classes that carry IP; anything else, or unknown, is not.
const IP_CLASSES: &[&str] = &[
    "TCPClientInterface",
    "TCPServerInterface",
    "TCPInterface",
    "BackboneInterface",
    "BackboneClientInterface",
    "AutoInterface",
    "AutoInterfacePeer",
];
/// The local network's classes, for "Same Wi-Fi".
const LOCAL_CLASSES: &[&str] = &["AutoInterface", "AutoInterfacePeer"];
/// A computer found only over radio is not tried again for this long.
const RADIO_HOLD: Duration = Duration::from_secs(10 * 60);
const LINK_IDLE: Duration = Duration::from_secs(2 * 60);
const PATH_WAIT: Duration = Duration::from_secs(10);
const LINK_WAIT: Duration = Duration::from_secs(15);
/// One Link attempt for a page; a lost request is retried on a fresh path within the budget.
const LINK_TRY: Duration = Duration::from_secs(6);
/// After a network change the hub connections come back within a few seconds; a request waits
/// this long for one before it calls the computer unreachable.
const INTERFACE_WAIT: Duration = Duration::from_secs(8);
/// Inside the stack's 20 s from SYN to response, so Safari gets a page, not a reset.
#[cfg_attr(not(feature = "phone"), allow(dead_code))]
const PAGE_BUDGET: Duration = Duration::from_secs(17);
const PAIR_POLL: Duration = Duration::from_secs(2);
const PAIR_GIVE_UP: Duration = Duration::from_secs(10 * 60);

/// The tunnel's packets. The tunnel pushes what it reads with
/// [`input`](Self::input) and pulls what to write with
/// [`output`](Self::output) once [`set_wake`](Self::set_wake)'s callback says
/// there is some: it runs when the queue goes from empty to not.
#[derive(Default)]
pub struct TunnelPort {
    input: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    output: Mutex<VecDeque<Vec<u8>>>,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    counts: Mutex<PortCounts>,
}

/// What crossed the port and what became of page requests, for the tunnel's memory log.
#[derive(Clone, Debug, Default, serde::Serialize)]
struct PortCounts {
    taken: u64,
    refused: u64,
    queued: u64,
    overflow: u64,
    wakes: u64,
    pulled: u64,
    fetched: u64,
    failed: u64,
    last_failure: Option<String>,
    stack: Option<serde_json::Value>,
    trace: Vec<String>,
    /// What the phone decided while reaching computers, newest last.
    events: VecDeque<String>,
}

impl TunnelPort {
    /// The counters as JSON: packets in and out, wakes, page fetches, and the stack's own.
    pub fn diagnostics(&self) -> serde_json::Value {
        self.counts
            .lock()
            .ok()
            .and_then(|counts| serde_json::to_value(&*counts).ok())
            .unwrap_or(serde_json::Value::Null)
    }

    fn log(&self, line: String) {
        self.count(|c| {
            if c.events.len() == 40 {
                c.events.pop_front();
            }
            c.events.push_back(format!("{} {line}", now()));
        });
    }

    fn count(&self, update: impl FnOnce(&mut PortCounts)) {
        if let Ok(mut counts) = self.counts.lock() {
            update(&mut counts);
        }
    }

    /// One IPv6 packet the tunnel read; false when the bridge is not running
    /// or its queue is full (the packet is dropped, as a full link would).
    pub fn input(&self, packet: &[u8]) -> bool {
        if packet.is_empty() || packet.len() > MTU {
            return false;
        }
        let taken = self
            .input
            .lock()
            .ok()
            .and_then(|input| {
                input
                    .as_ref()
                    .map(|tx| tx.try_send(packet.to_vec()).is_ok())
            })
            .unwrap_or(false);
        self.count(|c| if taken { c.taken += 1 } else { c.refused += 1 });
        taken
    }

    /// Copies the next packet into `out` and returns its length, or 0 when
    /// none waits. A packet longer than `out` is dropped.
    pub fn output(&self, out: &mut [u8]) -> usize {
        let Ok(mut queue) = self.output.lock() else {
            return 0;
        };
        while let Some(packet) = queue.pop_front() {
            if packet.len() <= out.len() {
                out[..packet.len()].copy_from_slice(&packet);
                drop(queue);
                self.count(|c| c.pulled += 1);
                return packet.len();
            }
        }
        0
    }

    pub fn set_wake(&self, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        if let Ok(mut slot) = self.wake.lock() {
            *slot = wake;
        }
    }

    #[cfg_attr(not(feature = "phone"), allow(dead_code))]
    fn push(&self, packet: Vec<u8>) {
        let was_empty = match self.output.lock() {
            Ok(mut queue) if queue.len() < PACKET_QUEUE => {
                queue.push_back(packet);
                queue.len() == 1
            }
            _ => {
                self.count(|c| c.overflow += 1);
                return;
            }
        };
        self.count(|c| c.queued += 1);
        if was_empty && let Some(wake) = self.wake.lock().ok().and_then(|wake| wake.clone()) {
            self.count(|c| c.wakes += 1);
            wake();
        }
    }

    fn attach(&self, input: Option<mpsc::Sender<Vec<u8>>>) {
        if let Ok(mut slot) = self.input.lock() {
            *slot = input;
        }
        if let Ok(mut queue) = self.output.lock() {
            queue.clear();
        }
    }
}

pub(super) enum Command {
    Shed,
    DevicesChanged,
}

/// The tunnel's side while the network runs.
pub(super) struct Running {
    pub(super) links: Arc<Links>,
    commands: mpsc::Sender<Command>,
    task: tokio::task::JoinHandle<()>,
}

/// A pairing this phone started, as Your devices shows it.
pub(super) struct DevicePairing {
    pub(super) request_id: String,
    pub(super) name: Option<String>,
    pub(super) comparison_code: String,
    pub(super) state: &'static str,
    pub(super) error: Option<String>,
    cancelled: Arc<AtomicBool>,
}

struct Open {
    handle: LinkSessionHandle,
    last_used: Instant,
    /// The interface the Link leaves on; when it drops, the Link is dead.
    interface: Option<u64>,
}

/// Tells the host's apps that Your devices changed.
type OnChange = Box<dyn Fn() + Send + Sync>;
/// A line for the tunnel's memory log.
type OnLog = Box<dyn Fn(String) + Send + Sync>;

/// One Link per computer, opened on demand.
pub(super) struct Links {
    handle: ReticulumHandle,
    identity: Identity,
    on_change: OnChange,
    on_log: OnLog,
    open: Mutex<HashMap<[u8; 16], Open>>,
    radio_until: Mutex<HashMap<[u8; 16], Instant>>,
    connecting: Mutex<HashMap<[u8; 16], Arc<tokio::sync::Mutex<()>>>>,
    /// How each computer was last reached, in this run.
    routes: Mutex<HashMap<[u8; 16], BridgeRoute>>,
    /// Computers that answered that they no longer have this phone paired.
    removed: Mutex<HashSet<[u8; 16]>>,
}

impl Links {
    /// `removed`, `connected`, `radio_path` or `ready`, for Your devices.
    pub(super) fn state(&self, dest: &[u8; 16]) -> &'static str {
        if self
            .removed
            .lock()
            .is_ok_and(|removed| removed.contains(dest))
        {
            "removed"
        } else if self.open.lock().is_ok_and(|open| open.contains_key(dest)) {
            "connected"
        } else if self.radio_held(dest) {
            "radio_path"
        } else {
            "ready"
        }
    }

    pub(super) fn route(&self, dest: &[u8; 16]) -> Option<BridgeRoute> {
        self.routes.lock().ok()?.get(dest).cloned()
    }

    /// Records the computer's answer: `Unpaired` marks it removed; any other
    /// answer clears that.
    fn answered(&self, dest: [u8; 16], refused: Option<ErrorCode>) {
        let changed = self.removed.lock().is_ok_and(|mut removed| {
            if refused == Some(ErrorCode::Unpaired) {
                removed.insert(dest)
            } else {
                removed.remove(&dest)
            }
        });
        if changed {
            self.changed();
        }
    }

    fn forget_device(&self, dest: &[u8; 16]) {
        if let Ok(mut removed) = self.removed.lock() {
            removed.remove(dest);
        }
        if let Ok(mut routes) = self.routes.lock() {
            routes.remove(dest);
        }
    }

    /// Whether any computer has a Link open: the idle and offline checks need one.
    #[cfg(feature = "phone")]
    fn any_open(&self) -> bool {
        self.open.lock().is_ok_and(|open| !open.is_empty())
    }

    fn radio_held(&self, dest: &[u8; 16]) -> bool {
        self.radio_until
            .lock()
            .is_ok_and(|held| held.get(dest).is_some_and(|until| Instant::now() < *until))
    }

    fn hold_radio(&self, dest: [u8; 16]) {
        if let Ok(mut held) = self.radio_until.lock() {
            held.insert(dest, Instant::now() + RADIO_HOLD);
        }
        self.changed();
    }

    fn changed(&self) {
        (self.on_change)();
    }

    fn log(&self, line: String) {
        (self.on_log)(line);
    }

    async fn link(self: &Arc<Self>, dest: [u8; 16]) -> Result<LinkSessionHandle, Failure> {
        if let Some(handle) = self.touch(&dest) {
            return Ok(handle);
        }
        if self.radio_held(&dest) {
            return Err(Failure::Radio);
        }
        let gate = self
            .connecting
            .lock()
            .map_err(|_| Failure::Unreachable)?
            .entry(dest)
            .or_default()
            .clone();
        let _one = gate.lock().await;
        if let Some(handle) = self.touch(&dest) {
            return Ok(handle);
        }
        let (session, interface) = self.establish(dest).await?;
        let LinkSession {
            handle,
            mut events,
            mut resource_offers,
        } = session;
        let link_id = handle.link_id();
        if let Ok(mut open) = self.open.lock() {
            open.insert(
                dest,
                Open {
                    handle: handle.clone(),
                    last_used: Instant::now(),
                    interface,
                },
            );
        }
        let links = Arc::downgrade(self);
        ratspeak_common::session::spawn(async move {
            loop {
                tokio::select! {
                    event = events.recv() => match event {
                        Some(LinkSessionEvent::Closed { .. }) | None => break,
                        Some(_) => {}
                    },
                    Some(offer) = resource_offers.recv() => {
                        let _ = offer.reject().await;
                    }
                }
            }
            if let Some(links) = links.upgrade() {
                links.forget(&dest, link_id);
            }
        });
        self.changed();
        Ok(handle)
    }

    fn touch(&self, dest: &[u8; 16]) -> Option<LinkSessionHandle> {
        let mut open = self.open.lock().ok()?;
        let entry = open.get_mut(dest)?;
        entry.last_used = Instant::now();
        Some(entry.handle.clone())
    }

    fn forget(&self, dest: &[u8; 16], link_id: [u8; 16]) {
        let removed = self.open.lock().is_ok_and(|mut open| {
            open.get(dest)
                .is_some_and(|entry| entry.handle.link_id() == link_id)
                && open.remove(dest).is_some()
        });
        if removed {
            self.changed();
        }
    }

    /// A Link to `dest`. A path learned before a network change can lead nowhere, so a failed
    /// Link drops the path and tries once more on a fresh one.
    async fn establish(&self, dest: [u8; 16]) -> Result<(LinkSession, Option<u64>), Failure> {
        match self.establish_once(dest).await {
            Err(failure @ (Failure::Unreachable | Failure::Timeout)) => {
                self.log(format!("link: {failure:?}, retrying on a fresh path"));
                let _ = self
                    .handle
                    .query_control_result(TransportQuery::DropPath { dest })
                    .await;
                self.establish_once(dest).await
            }
            other => other,
        }
    }

    async fn establish_once(&self, dest: [u8; 16]) -> Result<(LinkSession, Option<u64>), Failure> {
        let stats = self
            .handle
            .interface_stats()
            .await
            .map_err(|_| Failure::Unreachable)?
            .interfaces;
        let known = self.handle.has_path(dest).await.unwrap_or(false);
        self.log(format!("link: path known {known}"));
        if !known {
            let mut stats = stats;
            let waited = Instant::now() + INTERFACE_WAIT;
            let ip: Vec<_> = loop {
                let ip: Vec<_> = stats
                    .iter()
                    .filter(|entry| entry.online && entry.parent_id.is_none() && is_ip(entry))
                    .map(|entry| entry.id)
                    .collect();
                if !ip.is_empty() || Instant::now() >= waited {
                    break ip;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
                stats = self
                    .handle
                    .interface_stats()
                    .await
                    .map_err(|_| Failure::Unreachable)?
                    .interfaces;
            };
            // No internet or Wi-Fi connection up yet: unreachable, never "radio".
            if ip.is_empty() {
                let up: Vec<_> = stats
                    .iter()
                    .filter(|entry| entry.online)
                    .map(|entry| entry.name.as_str())
                    .collect();
                self.log(format!("link: no IP interface online; online: {up:?}"));
                return Err(Failure::Unreachable);
            }
            for id in ip {
                let options = PathRequestOptions {
                    on_interface: Some(id),
                    ..PathRequestOptions::default()
                };
                if self.handle.request_path(dest, options).await.is_err() {
                    return Err(Failure::Unreachable);
                }
            }
            let asked = Instant::now();
            let deadline = asked + PATH_WAIT;
            while !self.handle.has_path(dest).await.unwrap_or(false) {
                if Instant::now() >= deadline {
                    self.log("link: no path answer within 10 s".into());
                    return Err(Failure::Unreachable);
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            self.log(format!(
                "link: path found in {} ms",
                asked.elapsed().as_millis()
            ));
        }
        let first_hop = match self
            .handle
            .query_control_result(TransportQuery::GetNextHopInterfaceId { dest })
            .await
        {
            Ok(TransportQueryResponse::IntResult(id)) if id >= 0 => Some(id as u64),
            _ => None,
        };
        // A path kept across a network change leads through a connection that may still be
        // reconnecting; a Link request sent before it is back would be lost.
        let waited = Instant::now() + INTERFACE_WAIT;
        let stats = loop {
            let stats = self
                .handle
                .interface_stats()
                .await
                .map_err(|_| Failure::Unreachable)?
                .interfaces;
            // A first hop that no longer exists will not come back; that path is stale.
            let back = first_hop
                .and_then(|id| stats.iter().find(|entry| entry.id == id))
                .is_none_or(|entry| entry.online);
            if back || Instant::now() >= waited {
                break stats;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        // A network change can replace the interface a stored path names: that path is stale, so
        // `establish` drops it and asks again. Only a first hop that exists and is a radio is radio.
        let hop = first_hop.and_then(|id| stats.iter().find(|entry| entry.id == id));
        self.log(match hop {
            Some(entry) => format!(
                "link: first hop {} ({}) online {}",
                entry.name,
                entry
                    .identity
                    .as_ref()
                    .map_or("?", |identity| identity.class_name.as_str()),
                entry.online
            ),
            None => format!("link: first hop {first_hop:?} is gone (stale path)"),
        });
        let first = match hop {
            None => return Err(Failure::Unreachable),
            Some(entry) if !is_ip(entry) => {
                self.hold_radio(dest);
                return Err(Failure::Radio);
            }
            Some(entry) => entry,
        };
        let first_id = first.id;
        // A spawned peer or client reads as the interface it belongs to.
        let named = first
            .parent_id
            .and_then(|parent| stats.iter().find(|entry| entry.id == parent))
            .unwrap_or(first);
        let route = BridgeRoute {
            interface: named.name.clone(),
            hops: self.handle.hops_to(dest).await.unwrap_or(0),
            local_network: first
                .identity
                .as_ref()
                .is_some_and(|identity| LOCAL_CLASSES.contains(&identity.class_name.as_str())),
        };
        if let Ok(mut routes) = self.routes.lock() {
            routes.insert(dest, route);
        }
        let options = LinkConnectOptions {
            path_timeout: PATH_WAIT,
            client_label: "ratspeak.bridge.phone".into(),
            identify: true,
            ..LinkConnectOptions::default()
        };
        let session = tokio::time::timeout(
            LINK_TRY,
            self.handle
                .connect_link(dest, self.identity.clone(), options),
        )
        .await
        .map_err(|_| {
            self.log("link: no Link within 6 s".into());
            Failure::Timeout
        })?
        .map_err(|error| {
            self.log(format!("link: connect failed: {error}"));
            Failure::Unreachable
        })?;
        self.log(format!("link: up, mdu {}", session.handle.mdu()));
        if session.handle.mdu() <= rns_wire::constants::LINK_MDU {
            session.handle.close().await;
            self.hold_radio(dest);
            return Err(Failure::Radio);
        }
        Ok((session, Some(first_id)))
    }

    /// One request on `dest`'s Link, all of it before `deadline`.
    async fn request(
        self: &Arc<Self>,
        dest: [u8; 16],
        path: &str,
        data: rmpv::Value,
        deadline: Instant,
    ) -> Result<rmpv::Value, Failure> {
        let link = tokio::time::timeout_at(deadline.into(), self.link(dest))
            .await
            .map_err(|_| Failure::Timeout)??;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let options = RequestOptions {
            timeout: Some(remaining),
            max_response_size: Some(MAX_RESPONSE),
            ..RequestOptions::default()
        };
        let sent = Instant::now();
        let answer =
            tokio::time::timeout(remaining, link.request_with_options(path, data, options)).await;
        self.log(match &answer {
            Ok(Ok(_)) => format!(
                "request {path}: answered in {} ms",
                sent.elapsed().as_millis()
            ),
            Ok(Err(error)) => format!("request {path}: {error}"),
            Err(_) => format!("request {path}: no answer in {} ms", remaining.as_millis()),
        });
        match answer {
            Ok(Ok(response)) => {
                self.touch(&dest);
                Ok(response.value)
            }
            // A Link that stops answering (often a network change) is dropped, so the next
            // request builds a fresh one instead of waiting on it again.
            Ok(Err(LinkSessionError::Timeout(_))) | Err(_) => {
                self.forget(&dest, link.link_id());
                link.close().await;
                Err(Failure::Timeout)
            }
            Ok(Err(
                LinkSessionError::ResponseRejected { .. }
                | LinkSessionError::RequestRequiresResource { .. }
                | LinkSessionError::PayloadTooLarge { .. },
            )) => Err(Failure::BadReply),
            Ok(Err(_)) => {
                self.forget(&dest, link.link_id());
                Err(Failure::Unreachable)
            }
        }
    }

    async fn close(&self, dest: &[u8; 16]) {
        let entry = self.open.lock().ok().and_then(|mut open| open.remove(dest));
        if let Some(entry) = entry {
            entry.handle.close().await;
        }
    }

    async fn close_all(&self) {
        let all: Vec<Open> = self
            .open
            .lock()
            .map(|mut open| open.drain().map(|(_, entry)| entry).collect())
            .unwrap_or_default();
        for entry in all {
            entry.handle.close().await;
        }
    }

    /// Closes every Link whose interface has dropped (a network change, a hub reconnect), so the
    /// next page builds a fresh one at once instead of waiting out a dead Link.
    #[cfg_attr(not(feature = "phone"), allow(dead_code))]
    async fn close_offline(&self) {
        if self.open.lock().is_ok_and(|open| open.is_empty()) {
            return;
        }
        let Ok(stats) = self.handle.interface_stats().await else {
            return;
        };
        let online = |id: u64| {
            stats
                .interfaces
                .iter()
                .any(|entry| entry.id == id && entry.online)
        };
        let dead: Vec<Open> = self
            .open
            .lock()
            .map(|mut open| {
                let gone: Vec<_> = open
                    .iter()
                    .filter(|(_, entry)| entry.interface.is_some_and(|id| !online(id)))
                    .map(|(dest, _)| *dest)
                    .collect();
                gone.iter().filter_map(|dest| open.remove(dest)).collect()
            })
            .unwrap_or_default();
        if dead.is_empty() {
            return;
        }
        for entry in dead {
            entry.handle.close().await;
        }
        self.changed();
    }

    #[cfg_attr(not(feature = "phone"), allow(dead_code))]
    async fn close_idle(&self) {
        let idle: Vec<Open> = self
            .open
            .lock()
            .map(|mut open| {
                let stale: Vec<_> = open
                    .iter()
                    .filter(|(_, entry)| entry.last_used.elapsed() >= LINK_IDLE)
                    .map(|(dest, _)| *dest)
                    .collect();
                stale.iter().filter_map(|dest| open.remove(dest)).collect()
            })
            .unwrap_or_default();
        let closed = !idle.is_empty();
        for entry in idle {
            entry.handle.close().await;
        }
        if closed {
            self.changed();
        }
    }
}

fn is_ip(entry: &InterfaceStatRpcEntry) -> bool {
    entry
        .identity
        .as_ref()
        .is_some_and(|identity| IP_CLASSES.contains(&identity.class_name.as_str()))
}

/// Starts the tunnel's side where the profile allows it.
pub(super) async fn start<H: BridgeHost>(state: &Arc<H>) {
    if !state.allows(BridgeFeature::Client) {
        return;
    }
    let _control = state.bridge().control.lock().await;
    if state.bridge().lock().phone.is_some() {
        return;
    }
    let Some(handle) = state.reticulum().map(|running| running.handle) else {
        return;
    };
    let identity = match state.bridge().identity(state) {
        Ok(identity) => identity,
        Err(_) => {
            tracing::warn!(reason = "identity_unavailable", "the bridge did not start");
            return;
        }
    };
    let changed = Arc::downgrade(state);
    let logged = Arc::downgrade(state);
    let links = Arc::new(Links {
        handle,
        identity,
        on_change: Box::new(move || {
            if let Some(state) = changed.upgrade() {
                state.bridge().changed(&*state);
            }
        }),
        on_log: Box::new(move |line| {
            if let Some(state) = logged.upgrade() {
                state.bridge().tunnel.log(line);
            }
        }),
        open: Mutex::default(),
        radio_until: Mutex::default(),
        connecting: Mutex::default(),
        routes: Mutex::default(),
        removed: Mutex::default(),
    });
    let (commands, command_rx) = mpsc::channel(16);
    let (input_tx, input_rx) = mpsc::channel(PACKET_QUEUE);
    state.bridge().tunnel.attach(Some(input_tx));
    let task = ratspeak_common::session::spawn(run(
        Arc::downgrade(state),
        Arc::clone(&links),
        input_rx,
        command_rx,
    ));
    state.bridge().lock().phone = Some(Running {
        links,
        commands,
        task,
    });
}

/// Stops it; the caller holds the bridge's control lock.
pub(super) async fn stop<H: BridgeHost + ?Sized>(state: &H) {
    state.bridge().tunnel.attach(None);
    let Some(running) = state.bridge().lock().phone.take() else {
        return;
    };
    drop(running.commands);
    let mut task = running.task;
    if tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .is_err()
    {
        task.abort();
    }
    running.links.close_all().await;
    if let Some(pairing) = state.bridge().lock().device_pairing.as_ref() {
        pairing.cancelled.store(true, Ordering::Release);
    }
}

pub(super) fn shed<H: BridgeHost + ?Sized>(state: &H) {
    if let Some(running) = state.bridge().lock().phone.as_ref() {
        let _ = running.commands.try_send(Command::Shed);
    }
}

fn devices_changed<H: BridgeHost + ?Sized>(state: &H) {
    if let Some(running) = state.bridge().lock().phone.as_ref() {
        let _ = running.commands.try_send(Command::DevicesChanged);
    }
}

#[cfg_attr(not(feature = "phone"), allow(dead_code))]
fn device_list<H: BridgeHost + ?Sized>(state: &H) -> Vec<(std::net::Ipv6Addr, [u8; 16])> {
    state
        .bridge()
        .lock()
        .stored
        .devices
        .iter()
        .filter_map(StoredDevice::dest)
        .map(|dest| (device_address(&dest), dest))
        .collect()
}

#[cfg(feature = "phone")]
async fn run<H: BridgeHost>(
    state: Weak<H>,
    links: Arc<Links>,
    mut input: mpsc::Receiver<Vec<u8>>,
    mut commands: mpsc::Receiver<Command>,
) {
    use ratspeak_bridge::limits::MAX_CONNECTIONS;
    use ratspeak_bridge::phone::{ConnId, Event, PhoneStack};

    let Some(devices_state) = state.upgrade() else {
        return;
    };
    let mut devices = device_list(&devices_state);
    drop(devices_state);
    let mut stack = PhoneStack::new(Instant::now());
    let addresses = |devices: &[(std::net::Ipv6Addr, [u8; 16])]| {
        devices
            .iter()
            .map(|(address, _)| *address)
            .collect::<Vec<_>>()
    };
    stack.set_devices(&addresses(&devices));
    let (done_tx, mut done) =
        mpsc::channel::<(ConnId, Vec<u8>, Option<Failure>)>(MAX_CONNECTIONS * 2);
    let mut last_stats = None;
    let mut waiting = std::collections::HashSet::new();
    let mut sweep = tokio::time::interval(Duration::from_secs(30));
    let mut watch = tokio::time::interval(Duration::from_secs(2));
    // With no Link open both checks rest, and resume without a burst of missed ticks.
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let open = links.any_open();
        let wake = stack
            .next_poll(Instant::now())
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(3600));
        tokio::select! {
            packet = input.recv() => {
                let Some(packet) = packet else { break };
                let now = Instant::now();
                stack.input(&packet, now);
                while let Ok(packet) = input.try_recv() {
                    stack.input(&packet, now);
                }
            }
            Some((conn, response, failure)) = done.recv() => {
                if let Some(state) = state.upgrade() {
                    state.bridge().tunnel.count(|c| match failure {
                        None => c.fetched += 1,
                        Some(failure) => {
                            c.failed += 1;
                            c.last_failure = Some(format!("{failure:?}"));
                        }
                    });
                }
                if waiting.remove(&conn) {
                    stack.respond(conn, response);
                }
            }
            command = commands.recv() => match command {
                Some(Command::Shed) => {
                    stack.shed(Instant::now());
                    waiting.clear();
                    links.close_all().await;
                }
                Some(Command::DevicesChanged) => {
                    let Some(state) = state.upgrade() else { break };
                    devices = device_list(&state);
                    stack.set_devices(&addresses(&devices));
                }
                None => break,
            },
            _ = tokio::time::sleep_until(wake.into()) => {}
            _ = sweep.tick(), if open => links.close_idle().await,
            _ = watch.tick(), if open => links.close_offline().await,
        }
        for event in stack.poll(Instant::now()) {
            match event {
                Event::PageRequest {
                    conn,
                    device,
                    method,
                    request,
                } => {
                    waiting.insert(conn);
                    let dest = devices
                        .iter()
                        .find(|(address, _)| *address == device)
                        .map(|(_, dest)| *dest);
                    let links = Arc::clone(&links);
                    let done = done_tx.clone();
                    ratspeak_common::session::spawn(async move {
                        let (response, failure) = match fetch(&links, dest, &request).await {
                            Ok(response) => (response, None),
                            Err(failure) => (
                                ratspeak_bridge::page::failure_response(failure, method),
                                Some(failure),
                            ),
                        };
                        let _ = done.send((conn, response, failure)).await;
                    });
                }
                Event::Closed { conn } => {
                    waiting.remove(&conn);
                }
            }
        }
        let Some(state) = state.upgrade() else { break };
        while let Some(packet) = stack.output() {
            state.bridge().tunnel.push(packet);
        }
        let stats = stack.stats();
        if last_stats != Some(stats) {
            last_stats = Some(stats);
            let value = serde_json::to_value(stats).ok();
            let trace = stack.trace();
            state.bridge().tunnel.count(|c| {
                c.stack = value;
                c.trace = trace;
            });
        }
    }
}

/// Without the TCP stack the tunnel's packets go nowhere; Links still idle out.
#[cfg(not(feature = "phone"))]
async fn run<H: BridgeHost>(
    _state: Weak<H>,
    links: Arc<Links>,
    mut input: mpsc::Receiver<Vec<u8>>,
    mut commands: mpsc::Receiver<Command>,
) {
    loop {
        tokio::select! {
            packet = input.recv() => if packet.is_none() { break },
            command = commands.recv() => match command {
                Some(Command::Shed) => links.close_all().await,
                Some(Command::DevicesChanged) => {}
                None => break,
            },
        }
    }
}

/// One page request carried to `dest` and its HTTP response.
#[cfg_attr(not(feature = "phone"), allow(dead_code))]
async fn fetch(
    links: &Arc<Links>,
    dest: Option<[u8; 16]>,
    head: &[u8],
) -> Result<Vec<u8>, Failure> {
    let dest = dest.ok_or(Failure::Unreachable)?;
    let data = wire::page_request_value(head).map_err(|_| Failure::BadReply)?;
    let value = links
        .request(dest, wire::PATH_PAGE, data, Instant::now() + PAGE_BUDGET)
        .await?;
    match wire::PageReply::from_value(value) {
        // An HTTP reply may be the page's own refusal, so only a login clears `removed`.
        Ok(wire::PageReply::Http(response)) => Ok(response),
        Ok(wire::PageReply::Error(code)) => {
            links.answered(dest, Some(code));
            Err(Failure::Refused(code))
        }
        Err(_) => Err(Failure::BadReply),
    }
}

fn running_links<H: BridgeHost + ?Sized>(state: &H) -> BridgeResult<Arc<Links>> {
    state
        .require(BridgeFeature::Client)
        .map_err(BridgeError::Unavailable)?;
    state
        .bridge()
        .lock()
        .phone
        .as_ref()
        .map(|running| Arc::clone(&running.links))
        .ok_or_else(|| BridgeError::Unreachable("Ratspeak Core is not connected yet".into()))
}

fn failure_message(failure: Failure) -> String {
    match failure {
        Failure::Radio => {
            "This computer is reachable only over radio, which Your devices never uses. Connect both over the internet or Wi-Fi."
        }
        Failure::Timeout => "This computer didn’t answer in time. Try again.",
        Failure::Refused(ErrorCode::Unpaired) => {
            "This computer no longer has this iPhone paired. Pair it again."
        }
        Failure::Refused(ErrorCode::Closed) => {
            "Pairing is closed on this computer. Choose Add a phone there first."
        }
        Failure::Refused(ErrorCode::Bad) => "This code is no longer valid. Scan a new one.",
        Failure::Refused(ErrorCode::Busy) => {
            "Another phone is pairing with this computer. Try again in a moment."
        }
        Failure::Refused(ErrorCode::Version) => "Update Ratspeak Core on both devices.",
        Failure::Refused(_) | Failure::BadReply => "The computer’s reply could not be read.",
        Failure::Unreachable => {
            "This computer can’t be reached. Check that it’s on, connected and sharing its page."
        }
    }
    .to_owned()
}

/// Pairs with the computer `qr` names: reaches it, then polls `/pair` in the
/// background. Returns the request's id and the six digits to compare.
pub async fn pair_device<H: BridgeHost>(
    state: &Arc<H>,
    qr: &str,
    phone: Option<&str>,
) -> BridgeResult<(String, String)> {
    let links = running_links(state)?;
    let code = PairingCode::parse(qr).map_err(|error| BridgeError::Invalid(error.to_string()))?;
    let dest = code.dest_hash;
    tokio::time::timeout(LINK_WAIT + PATH_WAIT, links.link(dest))
        .await
        .map_err(|_| Failure::Timeout)
        .and_then(|link| link)
        .map_err(|failure| BridgeError::Unreachable(failure_message(failure)))?;
    let device_key = links
        .handle
        .recall_without_use(dest)
        .await
        .ok()
        .flatten()
        .map(|recalled| recalled.identity.get_public_key())
        .ok_or_else(|| BridgeError::Unreachable(failure_message(Failure::Unreachable)))?;
    let comparison = format_comparison_code(comparison_code(
        &device_key,
        &links.identity.get_public_key(),
        &code.secret,
    ));
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut inner = state.bridge().lock();
        if let Some(previous) = inner.device_pairing.as_ref() {
            previous.cancelled.store(true, Ordering::Release);
        }
        inner.device_pairing = Some(DevicePairing {
            request_id: request_id.clone(),
            name: None,
            comparison_code: comparison.clone(),
            state: "pending",
            error: None,
            cancelled: Arc::clone(&cancelled),
        });
    }
    state.bridge().changed(state);
    let request = PairRequest {
        secret: code.secret,
        name: phone_name(phone),
    };
    ratspeak_common::session::spawn(poll_pairing(
        Arc::downgrade(state),
        links,
        dest,
        request,
        request_id.clone(),
        cancelled,
    ));
    Ok((request_id, comparison))
}

async fn poll_pairing<H: BridgeHost>(
    state: Weak<H>,
    links: Arc<Links>,
    dest: [u8; 16],
    request: PairRequest,
    request_id: String,
    cancelled: Arc<AtomicBool>,
) {
    let started = Instant::now();
    let mut misses = 0;
    while !cancelled.load(Ordering::Acquire) {
        let reply = links
            .request(
                dest,
                wire::PATH_PAIR,
                request.to_value(),
                Instant::now() + LINK_WAIT,
            )
            .await
            .map(|value| PairReply::from_value(&value).map_err(|_| Failure::BadReply))
            .and_then(|reply| reply);
        let Some(state) = state.upgrade() else {
            return;
        };
        let (pairing_state, name, error) = match reply {
            Ok(PairReply::State { state, name }) => (state.as_str(), Some(name), None),
            Ok(PairReply::Error(code)) => (
                "failed",
                None,
                Some(failure_message(Failure::Refused(code))),
            ),
            Err(failure) => {
                misses += 1;
                if misses < 3 {
                    tokio::time::sleep(PAIR_POLL).await;
                    continue;
                }
                ("failed", None, Some(failure_message(failure)))
            }
        };
        misses = 0;
        let pairing_state = if pairing_state == "pending" && started.elapsed() >= PAIR_GIVE_UP {
            "expired"
        } else {
            pairing_state
        };
        if pairing_state == "approved" {
            let name = name.clone().unwrap_or_else(|| "Computer".into());
            {
                let mut inner = state.bridge().lock();
                let id = hex::encode(dest);
                inner.stored.devices.retain(|device| device.id != id);
                inner.stored.devices.push(StoredDevice {
                    id,
                    name,
                    paired_at: now(),
                });
            }
            if state.bridge().save(&state).await.is_err() {
                tracing::warn!(reason = "save_failed", "a paired computer was not saved");
            }
            links.answered(dest, None);
            devices_changed(&state);
        }
        let current = {
            let mut inner = state.bridge().lock();
            match inner.device_pairing.as_mut() {
                Some(pairing) if pairing.request_id == request_id => {
                    pairing.state = pairing_state;
                    pairing.name = name.or(pairing.name.take());
                    pairing.error = error;
                    true
                }
                _ => false,
            }
        };
        if current {
            state.bridge().changed(&state);
        }
        if !current || pairing_state != "pending" {
            return;
        }
        drop(state);
        tokio::time::sleep(PAIR_POLL).await;
    }
}

pub async fn cancel_pairing<H: BridgeHost>(state: &Arc<H>, request_id: &str) -> BridgeResult<()> {
    {
        let mut inner = state.bridge().lock();
        match inner.device_pairing.take() {
            Some(pairing) if pairing.request_id == request_id => {
                pairing.cancelled.store(true, Ordering::Release);
            }
            other => {
                inner.device_pairing = other;
                return Err(BridgeError::NotFound("No such pairing"));
            }
        }
    }
    state.bridge().changed(state);
    Ok(())
}

fn paired_device<H: BridgeHost + ?Sized>(state: &H, device_id: &str) -> BridgeResult<[u8; 16]> {
    let dest = parse_hash(device_id).ok_or(BridgeError::NotFound("That computer is not paired"))?;
    state
        .bridge()
        .lock()
        .stored
        .devices
        .iter()
        .any(|device| device.id == device_id)
        .then_some(dest)
        .ok_or(BridgeError::NotFound("That computer is not paired"))
}

pub async fn rename_device<H: BridgeHost>(
    state: &Arc<H>,
    device_id: &str,
    name: &str,
) -> BridgeResult<()> {
    let name = clean_name(name, MAX_DEVICE_NAME)?;
    paired_device(state, device_id)?;
    {
        let mut inner = state.bridge().lock();
        if let Some(device) = inner
            .stored
            .devices
            .iter_mut()
            .find(|device| device.id == device_id)
        {
            device.name = name;
        }
    }
    state.bridge().save(state).await?;
    state.bridge().changed(state);
    Ok(())
}

pub async fn remove_device<H: BridgeHost>(state: &Arc<H>, device_id: &str) -> BridgeResult<()> {
    let dest = paired_device(state, device_id)?;
    state
        .bridge()
        .lock()
        .stored
        .devices
        .retain(|device| device.id != device_id);
    let links = state
        .bridge()
        .lock()
        .phone
        .as_ref()
        .map(|running| Arc::clone(&running.links));
    if let Some(links) = links {
        links.forget_device(&dest);
        links.close(&dest).await;
    }
    devices_changed(state);
    state.bridge().save(state).await?;
    state.bridge().changed(state);
    Ok(())
}

/// The one-time Safari address for a paired computer's page.
pub async fn page_login<H: BridgeHost>(state: &Arc<H>, device_id: &str) -> BridgeResult<String> {
    let dest = paired_device(state, device_id)?;
    let links = running_links(state)?;
    let value = links
        .request(
            dest,
            wire::PATH_LOGIN,
            LoginRequest.to_value(),
            Instant::now() + LINK_WAIT + PATH_WAIT,
        )
        .await
        .map_err(|failure| BridgeError::Unreachable(failure_message(failure)))?;
    match LoginReply::from_value(&value) {
        Ok(LoginReply::Code { code, .. }) => {
            links.answered(dest, None);
            Ok(login_url(&device_address(&dest), &LoginCode(code)))
        }
        Ok(LoginReply::Error(code)) => {
            links.answered(dest, Some(code));
            Err(BridgeError::Unreachable(failure_message(Failure::Refused(
                code,
            ))))
        }
        Err(_) => Err(BridgeError::Unreachable(failure_message(Failure::BadReply))),
    }
}
