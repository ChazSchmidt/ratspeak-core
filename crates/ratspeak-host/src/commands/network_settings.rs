//! The Network app's settings: discovery and joining, shared block lists, reachability
//! checks, publishing a server or radio, and the hosted inbox's storage and peering.

use std::sync::Arc;

use crate::commands::shared::{active_rns_config_dir, with_rns_config_lock};
use ratspeak_api::Ack;
use ratspeak_api::interfaces::{
    BackboneConnectionArgs, InterfaceIfacFields, InterfaceQueued, TcpConnectionArgs,
};
use ratspeak_api::network::{
    DiscoveredEntry, DiscoveredInterfaces, InterfacePublishingArgs, NetworkSettings,
    PropagationHostingOptions, PropagationStatus, RestartImpact,
};
use rns_transport::discovery::{DiscoveredInterface, DiscoveryStatus};
use rns_transport::messages::InterfaceStatRpcEntry;
use serde_json::Value;

use crate::State;
use crate::error::{AppError, AppResult};
use crate::helpers::validate_hex;
use crate::state::AppState;

/// The Discovered list holds this many entries, the best first.
pub const DISCOVERED_LIST_LIMIT: usize = 100;

/// Join automatically keeps at most this many servers.
const AUTOJOIN_MAX: u8 = 16;

pub(crate) fn rns_handle(state: &AppState) -> Option<rns_runtime::reticulum::ReticulumHandle> {
    state
        .rns
        .read()
        .ok()
        .and_then(|r| r.as_ref().map(|mgr| mgr.handle.clone()))
}

fn hashes(values: &[String], what: &str) -> AppResult<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        let v = value.trim().to_ascii_lowercase();
        if !validate_hex(&v, 32, 32) {
            return Err(AppError::bad_request(format!(
                "{what} must be 32 hex characters"
            )));
        }
        if !out.contains(&v) {
            out.push(v);
        }
    }
    Ok(out)
}

pub(crate) async fn restart(state: &Arc<AppState>) -> AppResult<()> {
    ratspeak_runtime::restart_rns_lxmf(Arc::clone(state))
        .await
        .map_err(|_| AppError::internal("the network could not restart safely"))
}

async fn persist(state: &AppState, key: &'static str, value: String) -> AppResult<()> {
    crate::db::spawn_db(state.db.clone(), move |p| {
        crate::db::set_setting(&p, key, &value)
    })
    .await
    .map_err(|_| AppError::internal("settings db task panicked"))
}

async fn store(state: &AppState, settings: &NetworkSettings) -> AppResult<()> {
    let json =
        serde_json::to_string(settings).map_err(|_| AppError::internal("settings encode"))?;
    crate::db::spawn_db(state.db.clone(), move |p| {
        crate::db::try_set_setting(&p, ratspeak_runtime::state::NETWORK_SETTINGS_KEY, &json)
    })
    .await
    .map_err(|_| AppError::internal("settings db task panicked"))?
    .map_err(|e| AppError::database_unavailable(format!("Failed to save discovery: {e}")))?;
    if let Ok(mut slot) = state.network_settings.write() {
        *slot = settings.clone();
    }
    Ok(())
}

fn write_config(state: &AppState, settings: &NetworkSettings) -> AppResult<bool> {
    let config_dir = active_rns_config_dir(state);
    with_rns_config_lock(state, || {
        crate::rns_config::apply_network_settings(&config_dir, settings)
    })
    .map_err(|_| AppError::internal("The Reticulum config could not be written"))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::GetNetworkSettings)]
pub async fn api_network_settings(state: State<'_, Arc<AppState>>) -> AppResult<NetworkSettings> {
    Ok(reported(state.network_settings()))
}

/// Reticulum 1.6.2 always requires stamps; older apps read the retired switch as on.
fn reported(settings: NetworkSettings) -> NetworkSettings {
    NetworkSettings {
        require_stamps: true,
        ..settings
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::SetNetworkSettings)]
pub async fn set_network_settings(
    state: State<'_, Arc<AppState>>,
    args: NetworkSettings,
) -> AppResult<NetworkSettings> {
    ratspeak_runtime::network_ownership::require_local_interfaces(&state)
        .map_err(AppError::bad_request)?;
    if args.autojoin > AUTOJOIN_MAX {
        return Err(AppError::bad_request("join at most 16 servers"));
    }
    let previous = state.network_settings();
    let next = NetworkSettings {
        trusted_publishers: hashes(&args.trusted_publishers, "A publisher")?,
        require_stamps: previous.require_stamps,
        other: previous.other.clone(),
        block_list_sources: hashes(&args.block_list_sources, "A block list source")?,
        ..args
    };
    if next == previous {
        return Ok(reported(next));
    }
    store(&state, &next).await?;
    let changed = match write_config(&state, &next) {
        Ok(changed) => changed,
        Err(error) => {
            let _ = store(&state, &previous).await;
            return Err(error);
        }
    };
    // Every key here is read at network start.
    if changed
        && rns_handle(&state).is_some()
        && let Err(error) = restart(&state).await
    {
        // The running network still has the old keys; leave nothing half applied.
        let _ = write_config(&state, &previous);
        let _ = store(&state, &previous).await;
        return Err(error);
    }
    Ok(reported(next))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::GetRestartImpact)]
pub async fn api_restart_impact(state: State<'_, Arc<AppState>>) -> AppResult<RestartImpact> {
    #[cfg(feature = "lxst-voice")]
    let call = ratspeak_runtime::voice::voice_status(&state)
        .snapshot
        .and_then(|s| s.active_call)
        .map(|c| c.remote_lxmf_destination);
    #[cfg(not(feature = "lxst-voice"))]
    let call: Option<String> = None;
    let clients = match rns_handle(&state) {
        Some(handle) => handle
            .interface_stats()
            .await
            .map(|s| {
                s.interfaces
                    .iter()
                    .filter(|i| i.parent_id.is_none())
                    .filter_map(|i| i.clients)
                    .sum::<u64>()
            })
            .unwrap_or(0),
        None => 0,
    };
    Ok(RestartImpact {
        call,
        clients: clients.min(u64::from(u32::MAX)) as u32,
    })
}

fn kind_of(interface_type: &str) -> &'static str {
    match interface_type {
        "BackboneInterface" => "backbone",
        "TCPServerInterface" | "TCPClientInterface" => "tcp",
        "RNodeInterface" | "RNodeMultiInterface" | "KISSInterface" | "WeaveInterface" => "radio",
        "I2PInterface" => "i2p",
        _ => "other",
    }
}

/// What this device keeps: every interface name, each client's `host:port`,
/// the publishers it trusts, and the network identity it runs with.
#[derive(Default)]
struct Saved {
    names: Vec<String>,
    targets: Vec<(String, u16)>,
    trusted: Vec<String>,
    network: Option<[u8; 16]>,
}

impl Saved {
    /// A saved connection already points at `record`'s address.
    fn has(&self, record: &DiscoveredInterface) -> bool {
        matches!(
            (record.info.reachable_on.as_deref(), record.info.port),
            (Some(host), Some(port)) if self.targets.iter().any(|(h, p)| h == host && *p == port)
        )
    }
}

fn saved_connections(config_dir: &std::path::Path) -> Saved {
    let ifaces = crate::rns_config::get_all_interfaces(config_dir);
    let mut saved = Saved::default();
    let Some(groups) = ifaces.as_object() else {
        return saved;
    };
    for (group, entries) in groups {
        for entry in entries.as_array().into_iter().flatten() {
            if let Some(name) = entry.get("name").and_then(Value::as_str) {
                saved.names.push(name.to_string());
            }
            if !matches!(group.as_str(), "tcp_client" | "backbone_client") {
                continue;
            }
            let host = entry.get("target_host").and_then(Value::as_str);
            let port = entry
                .get("target_port")
                .and_then(Value::as_str)
                .and_then(|port| port.parse().ok());
            if let (Some(host), Some(port)) = (host, port) {
                saved.targets.push((host.to_string(), port));
            }
        }
    }
    saved
}

/// The live interface Join automatically made for `record`: a Backbone client
/// at its address that is no saved connection.
fn joined_interface<'a>(
    record: &DiscoveredInterface,
    live: &'a [InterfaceStatRpcEntry],
    saved: &Saved,
) -> Option<&'a InterfaceStatRpcEntry> {
    let (host, port) = (record.info.reachable_on.as_deref()?, record.info.port?);
    live.iter().find(|entry| {
        entry.parent_id.is_none()
            && entry.parent_interface_name.is_none()
            && !saved.names.contains(&entry.name)
            && entry.identity.as_ref().is_some_and(|identity| {
                identity.name
                    == rns_interface::backbone::BackboneClientConfig::new(
                        &identity.short_name,
                        host,
                        port,
                    )
                    .python_name()
            })
    })
}

fn entry(
    record: &DiscoveredInterface,
    live: &[InterfaceStatRpcEntry],
    saved: &Saved,
) -> DiscoveredEntry {
    let info = &record.info;
    let kind = kind_of(&info.interface_type);
    let address = info.reachable_on.clone();
    let added = saved.has(record);
    let reachable = address
        .as_deref()
        .is_some_and(|h| !h.ends_with(".i2p") && !h.ends_with(".onion"));
    let joined_interface = joined_interface(record, live, saved).map(|entry| entry.name.clone());
    let publisher = hex::encode(record.network_id);
    DiscoveredEntry {
        id: hex::encode(record.discovery_hash()),
        name: info.name.clone(),
        kind: kind.to_string(),
        status: match record.status {
            Some(DiscoveryStatus::Available) => "available",
            Some(DiscoveryStatus::Unknown) => "unknown",
            _ => "stale",
        }
        .to_string(),
        hops: record.hops,
        last_heard: record.last_heard.max(0.0) as u64,
        address,
        port: info.port,
        latitude: info.latitude,
        longitude: info.longitude,
        trusted: saved.trusted.contains(&publisher),
        publisher,
        frequency: info.frequency,
        bandwidth: info.bandwidth,
        spreading_factor: info.spreading_factor,
        coding_rate: info.coding_rate,
        private_network: info.ifac_netname.is_some() || info.ifac_netkey.is_some(),
        own_network: saved.network == Some(record.network_id),
        transport: info.transport_enabled,
        joined: joined_interface.is_some(),
        joined_interface,
        added,
        connectable: matches!(kind, "backbone" | "tcp")
            && reachable
            && info.port.is_some()
            && !added,
        stamp_value: record.stamp_value,
        heard_count: record.heard_count,
    }
}

fn status_rank(entry: &DiscoveredEntry) -> u8 {
    match entry.status.as_str() {
        "available" => 0,
        "unknown" => 1,
        _ => 2,
    }
}

/// It carries what connecting needs: a radio its settings, anything else an
/// address and port. I2P is never usable from this list.
fn usable(entry: &DiscoveredEntry) -> bool {
    match entry.kind.as_str() {
        "radio" => {
            entry.frequency.is_some()
                && entry.bandwidth.is_some()
                && entry.spreading_factor.is_some()
                && entry.coding_rate.is_some()
        }
        "i2p" => false,
        _ => entry.address.is_some() && entry.port.is_some(),
    }
}

/// Available first, then this device's own network, trusted, usable, the higher
/// stamp, fewer hops, more sightings, and the most recently heard.
fn ranking(a: &DiscoveredEntry, b: &DiscoveredEntry) -> std::cmp::Ordering {
    status_rank(a)
        .cmp(&status_rank(b))
        .then(b.own_network.cmp(&a.own_network))
        .then(b.trusted.cmp(&a.trusted))
        .then(usable(b).cmp(&usable(a)))
        .then(b.stamp_value.total_cmp(&a.stamp_value))
        .then(a.hops.cmp(&b.hops))
        .then(b.heard_count.cmp(&a.heard_count))
        .then(b.last_heard.cmp(&a.last_heard))
}

/// Which copy of one server stands for it: the freshest, this device's own
/// network's or a trusted publisher's first.
fn freshness(a: &DiscoveredEntry, b: &DiscoveredEntry) -> std::cmp::Ordering {
    status_rank(a)
        .cmp(&status_rank(b))
        .then((b.own_network || b.trusted).cmp(&(a.own_network || a.trusted)))
        .then(b.last_heard.cmp(&a.last_heard))
}

/// The list as the UI shows it: one row per server, best first, cut to
/// `limit`. A joined or saved entry always stays and counts toward the limit.
fn listed(
    records: &[DiscoveredInterface],
    live: &[InterfaceStatRpcEntry],
    saved: &Saved,
    limit: usize,
) -> Vec<DiscoveredEntry> {
    let mut entries: Vec<DiscoveredEntry> = records.iter().map(|r| entry(r, live, saved)).collect();
    // A publisher without transport has a new identity each start, so one server can be
    // stored several times; show it once, as last heard.
    entries.sort_by(freshness);
    let mut seen = std::collections::HashSet::new();
    entries.retain(|e| seen.insert((e.kind.clone(), e.name.clone(), e.address.clone(), e.port)));
    entries.sort_by(ranking);
    let held = entries.iter().filter(|e| e.joined || e.added).count();
    let mut room = limit.saturating_sub(held);
    entries.retain(|e| {
        if e.joined || e.added {
            return true;
        }
        let keep = room > 0;
        room = room.saturating_sub(1);
        keep
    });
    entries
}

async fn discovered(
    state: &AppState,
) -> Option<(
    rns_runtime::reticulum::ReticulumHandle,
    Vec<DiscoveredInterface>,
)> {
    let handle = rns_handle(state)?;
    let records = handle.discovered_interfaces().await;
    Some((handle, records))
}

async fn live_interfaces(
    handle: &rns_runtime::reticulum::ReticulumHandle,
) -> Vec<InterfaceStatRpcEntry> {
    handle
        .interface_stats()
        .await
        .map(|s| s.interfaces)
        .unwrap_or_default()
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::ListDiscoveredInterfaces)]
pub async fn api_discovered_interfaces(
    state: State<'_, Arc<AppState>>,
) -> AppResult<DiscoveredInterfaces> {
    let Some((handle, records)) = discovered(&state).await else {
        return Ok(DiscoveredInterfaces::default());
    };
    let enabled = handle.discovery_enabled().await && state.network_settings().discover;
    let live = live_interfaces(&handle).await;
    let saved = Saved {
        trusted: state.network_settings().trusted_publishers,
        network: handle
            .network_identity
            .as_ref()
            .map(|identity| identity.hash),
        ..saved_connections(&active_rns_config_dir(&state))
    };
    Ok(DiscoveredInterfaces {
        enabled,
        entries: listed(&records, &live, &saved, DISCOVERED_LIST_LIMIT),
    })
}

fn ifac_of(record: &DiscoveredInterface) -> InterfaceIfacFields {
    let info = &record.info;
    let private = info.ifac_netname.is_some() || info.ifac_netkey.is_some();
    InterfaceIfacFields {
        ifac_enabled: Some(private),
        ifac_network_name: info.ifac_netname.clone(),
        ifac_passphrase: info.ifac_netkey.clone().map(ratspeak_api::Secret::new),
        ifac_size: None,
    }
}

/// The published name as a connection name no saved interface has yet.
fn connection_name(name: &str, taken: &[String]) -> String {
    let name: String = name
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | '=' | '#') && !c.is_control())
        .collect();
    let name = name.trim();
    let base: String = if name.is_empty() {
        "Discovered server".to_string()
    } else {
        name.chars().take(58).collect::<String>().trim().to_string()
    };
    if !taken.contains(&base) {
        return base;
    }
    (2u32..)
        .map(|n| format!("{base} ({n})"))
        .find(|candidate| !taken.contains(candidate))
        .expect("an unused suffix exists")
}

async fn add_client(
    state: &State<'_, Arc<AppState>>,
    record: &DiscoveredInterface,
    name: String,
) -> AppResult<InterfaceQueued> {
    let info = &record.info;
    let (Some(host), Some(port)) = (info.reachable_on.clone(), info.port) else {
        return Err(AppError::bad_request(
            "This connection has no address to join.",
        ));
    };
    match kind_of(&info.interface_type) {
        "backbone" => {
            crate::commands::interfaces::add_backbone_connection(
                *state,
                BackboneConnectionArgs {
                    host,
                    port: i64::from(port),
                    name,
                    prefer_ipv6: false,
                    connect_timeout: None,
                    max_reconnect_tries: None,
                    i2p_tunneled: false,
                    ifac: ifac_of(record),
                },
            )
            .await
        }
        "tcp" => {
            crate::commands::interfaces::add_tcp_connection(
                *state,
                TcpConnectionArgs {
                    host,
                    port: i64::from(port),
                    name,
                    ifac: ifac_of(record),
                },
            )
            .await
        }
        _ => Err(AppError::bad_request(
            "Only servers can be joined over the internet.",
        )),
    }
}

/// Saves `record` as a connection; the saved one replaces a joined one, and
/// Join automatically skips saved addresses.
async fn save_connection(
    state: &State<'_, Arc<AppState>>,
    handle: &rns_runtime::reticulum::ReticulumHandle,
    record: &DiscoveredInterface,
) -> AppResult<InterfaceQueued> {
    let saved = saved_connections(&active_rns_config_dir(state));
    if saved.has(record) {
        return Err(AppError::conflict("That connection is already saved."));
    }
    let live = live_interfaces(handle).await;
    let joined = joined_interface(record, &live, &saved).map(|entry| entry.id);
    let name = connection_name(&record.info.name, &saved.names);
    let queued = add_client(state, record, name).await?;
    if let Some(id) = joined {
        rns_runtime::reticulum::teardown_interface(handle, id).await;
    }
    Ok(queued)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::ConnectDiscoveredInterface)]
pub async fn connect_discovered_interface(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> AppResult<InterfaceQueued> {
    let Some((handle, records)) = discovered(&state).await else {
        return Err(AppError::bad_request("The network isn't running."));
    };
    let id = id.to_ascii_lowercase();
    let record = records
        .into_iter()
        .find(|r| hex::encode(r.discovery_hash()) == id)
        .ok_or_else(|| AppError::bad_request("That connection is no longer discovered."))?;
    save_connection(&state, &handle, &record).await
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::KeepJoinedInterface)]
pub async fn keep_joined_interface(
    state: State<'_, Arc<AppState>>,
    name: String,
) -> AppResult<InterfaceQueued> {
    let Some((handle, mut records)) = discovered(&state).await else {
        return Err(AppError::bad_request("The network isn't running."));
    };
    let saved = saved_connections(&active_rns_config_dir(&state));
    let live = live_interfaces(&handle).await;
    records.sort_by(|a, b| b.last_heard.total_cmp(&a.last_heard));
    let record = records
        .into_iter()
        .find(|r| joined_interface(r, &live, &saved).is_some_and(|entry| entry.name == name))
        .ok_or_else(|| AppError::bad_request("That connection is no longer discovered."))?;
    save_connection(&state, &handle, &record).await
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::SetInterfacePublishing)]
pub async fn set_interface_publishing(
    state: State<'_, Arc<AppState>>,
    args: InterfacePublishingArgs,
) -> AppResult<Ack> {
    ratspeak_runtime::network_ownership::require_local_interfaces(&state)
        .map_err(AppError::bad_request)?;
    let origin = state.activity_request_fence();
    let _identity = state.identity_switch_lock.lock().await;
    if !state.is_current_activity_request_fence_after_identity_lock(origin) {
        return Err(AppError::conflict("The identity changed; try again."));
    }
    let config_dir = crate::commands::shared::active_rns_config_dir(&state);
    let ifaces = crate::rns_config::get_all_interfaces(&config_dir);
    let hub = crate::rns_config::hub_interfaces(&ifaces);
    let server = hub
        .tcp_server
        .iter()
        .chain(&hub.backbone_server)
        .any(|i| i.name == args.name);
    let radio = hub.rnode.iter().any(|i| i.name == args.name);
    if !server && !radio {
        return Err(AppError::bad_request(
            "Only servers and radios can be published.",
        ));
    }
    let reachable = args
        .reachable_on
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| crate::helpers::sanitize_text(s, 256));
    if args.enabled && server && reachable.is_none() {
        return Err(AppError::bad_request("Add the address others connect to."));
    }
    if args.enabled && server && reachable.as_deref().is_some_and(unreachable_address) {
        return Err(AppError::bad_request("Use an address others can reach."));
    }
    let coord = |v: Option<f64>, max: f64| {
        v.filter(|v| v.is_finite() && v.abs() <= max)
            .map(|v| format!("{:.3}", v))
    };
    let (lat, lon) = (coord(args.latitude, 90.0), coord(args.longitude, 180.0));
    let located = lat.is_some() && lon.is_some();
    // A published radio is for the maps, so it needs a place.
    if args.enabled && radio && !located {
        return Err(AppError::bad_request(
            "Add a location to publish this radio.",
        ));
    }
    if args.enabled
        && args.discovery_encrypt == Some(true)
        && crate::rns_config::load_network_identity(&config_dir).is_none()
    {
        return Err(AppError::bad_request(
            "Set or import a network identity in Settings › Network before publishing privately.",
        ));
    }
    let encrypted = args
        .discovery_encrypt
        .map(|on| {
            if on {
                "yes".to_owned()
            } else {
                "no".to_owned()
            }
        })
        .or_else(|| {
            let groups = ifaces.as_object()?;
            let entry = groups
                .values()
                .filter_map(serde_json::Value::as_array)
                .flatten()
                .find(|entry| {
                    entry.get("name").and_then(serde_json::Value::as_str)
                        == Some(args.name.as_str())
                })?;
            let value = entry.get("discovery_encrypt")?;
            value.as_str().map(str::to_owned).or_else(|| {
                value
                    .as_bool()
                    .map(|v| if v { "yes".into() } else { "no".into() })
            })
        });
    let on = |v: Option<String>| if args.enabled { v } else { None };
    let keys = [
        ("discoverable", on(Some("yes".to_string()))),
        ("reachable_on", on(if server { reachable } else { None })),
        ("latitude", on(if located { lat } else { None })),
        ("longitude", on(if located { lon } else { None })),
        (
            "publish_ifac",
            on(args.publish_ifac.then(|| "yes".to_string())),
        ),
        ("discovery_encrypt", encrypted),
        // Published under the connection's own name, never the identity's.
        ("discovery_name", None),
    ];
    // A radio saved a moment ago may still be reopening against its block; let it finish.
    for _ in 0..75 {
        if !state.interface_lifecycle_busy(&args.name) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    crate::commands::shared::with_rns_config_lock(&state, || {
        crate::rns_config::set_interface_keys(&config_dir, &args.name, &keys)
    })
    .map_err(AppError::bad_request)?;
    if rns_handle(&state).is_some() {
        ratspeak_runtime::restart_rns_lxmf_locked(&state)
            .await
            .map_err(|e| AppError::internal(e.to_string()))?;
    }
    Ok(Ack { ok: true })
}

/// Loopback and unspecified addresses only reach this device.
fn unreachable_address(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

#[ratspeak_host_macros::command(contract = ratspeak_api::network::SetPropagationHostingOptions)]
pub async fn set_propagation_hosting_options(
    state: State<'_, Arc<AppState>>,
    args: PropagationHostingOptions,
) -> AppResult<PropagationStatus> {
    if !(10..=100_000).contains(&args.storage_mb) {
        return Err(AppError::bad_request("storage must be 10 MB to 100 GB"));
    }
    let next = PropagationHostingOptions {
        chosen_peers: hashes(&args.chosen_peers, "An inbox")?,
        ..args
    };
    let previous = state.hosting_options();
    if next == previous {
        return Ok(crate::propagation::get_status_payload(&state));
    }
    let json = serde_json::to_string(&next).map_err(|_| AppError::internal("settings encode"))?;
    persist(&state, ratspeak_runtime::state::HOSTING_OPTIONS_KEY, json).await?;
    if let Ok(mut slot) = state.hosting_options.write() {
        *slot = next.clone();
    }
    if let Ok(mut lxmf) = state.lxmf.lock()
        && let Some(mgr) = lxmf.as_mut()
    {
        ratspeak_runtime::apply_hosting_options(&next, mgr);
    }
    // The hosted node sizes its store when it starts.
    if next.storage_mb != previous.storage_mb
        && state.effective_propagation_hosting()
        && rns_handle(&state).is_some()
    {
        restart(&state).await?;
    }
    crate::propagation::emit_propagation_update(&state);
    Ok(crate::propagation::get_status_payload(&state))
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    use rns_transport::discovery::app_data::DiscoveryInfo;
    use rns_transport::messages::InterfaceIdentity;

    fn server(name: &str, host: &str, last_heard: u64) -> DiscoveredInterface {
        DiscoveredInterface {
            info: DiscoveryInfo {
                name: name.to_string(),
                transport_id: [7; 16],
                interface_type: "BackboneInterface".to_string(),
                transport_enabled: true,
                reachable_on: Some(host.to_string()),
                port: Some(4242),
                ..DiscoveryInfo::default()
            },
            network_id: [9; 16],
            hops: 2,
            stamp_value: 0.0,
            stamp: Vec::new(),
            discovered: last_heard as f64,
            last_heard: last_heard as f64,
            heard_count: 0,
            status: Some(DiscoveryStatus::Available),
        }
    }

    fn many(count: u64) -> Vec<DiscoveredInterface> {
        (0..count)
            .map(|n| {
                server(
                    &format!("Server {n}"),
                    &format!("s{n}.example.org"),
                    1_000 + n,
                )
            })
            .collect()
    }

    fn backbone_client(id: u64, name: &str, host: &str) -> InterfaceStatRpcEntry {
        let mut stat = InterfaceStatRpcEntry::default();
        stat.id = id;
        stat.name = name.to_string();
        stat.online = true;
        stat.identity = Some(InterfaceIdentity::new(
            rns_interface::backbone::BackboneClientConfig::new(name, host, 4242).python_name(),
            name,
            "BackboneClientInterface",
        ));
        stat
    }

    fn names(entries: &[DiscoveredEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn the_retired_stamp_switch_reads_on_whatever_was_stored() {
        for stored in [false, true] {
            let settings = NetworkSettings {
                require_stamps: stored,
                discover: true,
                ..NetworkSettings::default()
            };
            let shown = reported(settings);
            assert!(shown.require_stamps && shown.discover);
        }
    }

    #[test]
    fn the_list_holds_the_hundred_most_recently_heard() {
        assert_eq!(DISCOVERED_LIST_LIMIT, 100);
        let records = many(130);
        let entries = listed(&records, &[], &Saved::default(), DISCOVERED_LIST_LIMIT);
        assert_eq!(entries.len(), 100);
        assert_eq!(entries[0].name, "Server 129");
        assert_eq!(entries[99].name, "Server 30");
        assert!(
            entries
                .windows(2)
                .all(|pair| pair[0].last_heard > pair[1].last_heard)
        );
        // Fewer than the limit are all listed.
        assert_eq!(
            listed(&many(40), &[], &Saved::default(), DISCOVERED_LIST_LIMIT).len(),
            40
        );
    }

    #[test]
    fn a_saved_or_joined_entry_stays_and_counts_toward_the_limit() {
        let records = many(130);
        // The two oldest: one saved, one Join automatically is connected to.
        let saved = Saved {
            names: vec!["Home".to_string()],
            targets: vec![("s0.example.org".to_string(), 4242)],
            ..Saved::default()
        };
        let live = [backbone_client(5, "Server 1", "s1.example.org")];
        let entries = listed(&records, &live, &saved, DISCOVERED_LIST_LIMIT);
        assert_eq!(entries.len(), 100);
        let listed_names = names(&entries);
        assert_eq!(listed_names[0], "Server 129");
        assert_eq!(&listed_names[97..], ["Server 32", "Server 1", "Server 0"]);
        let kept = &entries[99];
        assert!(kept.added && !kept.joined && !kept.connectable);
        assert!(saved.has(&records[0]) && !saved.has(&records[1]));
        let joined = &entries[98];
        assert!(joined.joined && !joined.added);
        assert_eq!(joined.joined_interface.as_deref(), Some("Server 1"));
        assert!(entries[..98].iter().all(|e| !e.joined && !e.added));
    }

    #[test]
    fn the_limit_applies_after_one_row_per_server() {
        // 150 records of one server under new identities, then 120 others.
        let mut records: Vec<DiscoveredInterface> = (0..150)
            .map(|n| {
                let mut record = server("Relay", "relay.example.org", 5_000 + n);
                record.network_id = [(n % 250) as u8; 16];
                record.info.transport_id = [(n % 250) as u8; 16];
                record
            })
            .collect();
        records.extend(many(120));
        let entries = listed(&records, &[], &Saved::default(), DISCOVERED_LIST_LIMIT);
        assert_eq!(entries.len(), 100);
        assert_eq!(entries[0].name, "Relay");
        assert_eq!(entries[0].last_heard, 5_149);
        assert_eq!(entries.iter().filter(|e| e.name == "Relay").count(), 1);
        assert_eq!(entries[99].name, "Server 21");
    }

    #[test]
    fn joined_means_an_unsaved_backbone_client_at_the_published_address() {
        let record = server("Maya's backbone", "maya.example.org", 10);
        let none = Saved::default();
        // Join automatically renames on a collision; the address still matches.
        let live = [backbone_client(
            3,
            "Maya's backbone (2)",
            "maya.example.org",
        )];
        assert_eq!(
            joined_interface(&record, &live, &none).map(|e| e.id),
            Some(3)
        );
        // Another server, a saved connection, and a server's accepted client are not it.
        let elsewhere = [backbone_client(3, "Maya's backbone", "other.example.org")];
        assert!(joined_interface(&record, &elsewhere, &none).is_none());
        let saved = Saved {
            names: vec!["Maya's backbone (2)".to_string()],
            targets: vec![("maya.example.org".to_string(), 4242)],
            ..Saved::default()
        };
        assert!(joined_interface(&record, &live, &saved).is_none());
        let mut child = backbone_client(4, "Maya's backbone", "maya.example.org");
        child.parent_id = Some(1);
        assert!(joined_interface(&record, &[child], &none).is_none());
        let mut radio = server("Ridge LoRa", "maya.example.org", 10);
        radio.info.reachable_on = None;
        assert!(joined_interface(&radio, &live, &none).is_none());
    }

    #[test]
    fn a_saved_name_never_replaces_another_connection() {
        let taken = vec!["Relay".to_string(), "Relay (2)".to_string()];
        assert_eq!(connection_name("Relay", &[]), "Relay");
        assert_eq!(connection_name("Relay", &taken), "Relay (3)");
        assert_eq!(connection_name(" [Re#lay]=\n", &[]), "Relay");
        assert_eq!(connection_name("\u{7}", &[]), "Discovered server");
        let long = connection_name(&"x".repeat(200), &["x".repeat(58)]);
        assert_eq!(long, format!("{} (2)", "x".repeat(58)));
        assert!(long.chars().count() <= 64);
    }

    fn trusting() -> Saved {
        Saved {
            trusted: vec![hex::encode([9u8; 16])],
            ..Saved::default()
        }
    }

    #[test]
    fn the_list_ranks_each_criterion_in_turn() {
        // Each row differs from the one above it in exactly one criterion.
        let mut chain = Vec::new();
        let mut row = server("A", "a.example.org", 100);
        row.stamp_value = 10.0;
        row.hops = 1;
        row.heard_count = 5;
        chain.push(row.clone());
        type Step = (&'static str, fn(&mut DiscoveredInterface));
        let steps: [Step; 8] = [
            ("B", |r| r.last_heard = 90.0),
            ("C", |r| r.heard_count = 4),
            ("D", |r| r.hops = 2),
            ("E", |r| r.stamp_value = 5.0),
            ("F", |r| r.info.port = None),
            ("G", |r| r.network_id = [8; 16]),
            ("H", |r| r.status = Some(DiscoveryStatus::Unknown)),
            ("I", |r| r.status = Some(DiscoveryStatus::Stale)),
        ];
        for (name, step) in steps {
            step(&mut row);
            row.info.name = name.to_string();
            row.info.reachable_on = Some(format!("{name}.example.org"));
            chain.push(row.clone());
        }
        chain.reverse();
        chain.swap(2, 6);
        let entries = listed(&chain, &[], &trusting(), 100);
        assert_eq!(
            names(&entries),
            ["A", "B", "C", "D", "E", "F", "G", "H", "I"]
        );
        assert!(entries[0].trusted && !entries[6].trusted);
        assert_eq!((entries[0].stamp_value, entries[0].heard_count), (10.0, 5));
    }

    #[test]
    fn usable_means_what_connecting_needs() {
        let none = Saved::default();
        let mut radio = server("Ridge LoRa", "x", 10);
        radio.info.interface_type = "RNodeInterface".to_string();
        radio.info.reachable_on = None;
        radio.info.port = None;
        radio.info.frequency = Some(915_000_000);
        radio.info.bandwidth = Some(125_000);
        radio.info.spreading_factor = Some(8);
        radio.info.coding_rate = Some(5);
        assert!(usable(&entry(&radio, &[], &none)));
        radio.info.coding_rate = None;
        assert!(!usable(&entry(&radio, &[], &none)));
        let mut i2p = server("Tunnel", "abcdef.b32.i2p", 10);
        i2p.info.interface_type = "I2PInterface".to_string();
        assert!(!usable(&entry(&i2p, &[], &none)));
        let mut tcp = server("Relay", "relay.example.org", 10);
        tcp.info.interface_type = "TCPServerInterface".to_string();
        assert!(usable(&entry(&tcp, &[], &none)));
        tcp.info.reachable_on = None;
        assert!(!usable(&entry(&tcp, &[], &none)));
    }

    #[test]
    fn the_limit_cuts_the_lowest_ranked_and_keeps_saved_ones() {
        let mut records: Vec<DiscoveredInterface> = (0..4)
            .map(|n| {
                let mut record = server(&format!("Up {n}"), &format!("u{n}.example.org"), 10);
                record.stamp_value = f64::from(n);
                record
            })
            .collect();
        for n in 0..2 {
            let mut record = server(&format!("Old {n}"), &format!("o{n}.example.org"), 99);
            record.status = Some(DiscoveryStatus::Stale);
            records.push(record);
        }
        let saved = Saved {
            names: vec!["Kept".to_string()],
            targets: vec![("o1.example.org".to_string(), 4242)],
            ..Saved::default()
        };
        let entries = listed(&records, &[], &saved, 4);
        assert_eq!(names(&entries), ["Up 3", "Up 2", "Up 1", "Old 1"]);
        assert!(entries[3].added);
    }

    #[test]
    fn one_server_shows_its_freshest_copy_a_trusted_one_first() {
        let twin = |heard: u64, publisher: u8, status: DiscoveryStatus| {
            let mut record = server("Relay", "relay.example.org", heard);
            record.network_id = [publisher; 16];
            record.status = Some(status);
            record
        };
        // An older copy with a higher stamp and more sightings is not the one shown.
        let mut older = twin(10, 8, DiscoveryStatus::Available);
        older.stamp_value = 20.0;
        older.heard_count = 9;
        let records = [older, twin(20, 7, DiscoveryStatus::Available)];
        let entries = listed(&records, &[], &trusting(), 100);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].last_heard, 20);
        // A trusted publisher's copy stands for the server over a newer one.
        let records = [
            twin(30, 8, DiscoveryStatus::Available),
            twin(10, 9, DiscoveryStatus::Available),
            twin(40, 9, DiscoveryStatus::Stale),
        ];
        let entries = listed(&records, &[], &trusting(), 100);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].trusted);
        assert_eq!(
            (entries[0].last_heard, entries[0].status.as_str()),
            (10, "available")
        );
        // So does a copy from this device's own network, trusted or not.
        let ours = Saved {
            network: Some([9; 16]),
            ..Saved::default()
        };
        let entries = listed(&records, &[], &ours, 100);
        assert!(entries[0].own_network && !entries[0].trusted);
        assert_eq!(entries[0].last_heard, 10);
    }

    #[test]
    fn entries_from_this_devices_network_say_so() {
        let mut record = server("Relay", "relay.example.org", 10);
        let none = Saved::default();
        assert!(!entry(&record, &[], &none).own_network);
        let ours = Saved {
            network: Some([9; 16]),
            ..Saved::default()
        };
        assert!(entry(&record, &[], &ours).own_network);
        record.network_id = [8; 16];
        assert!(!entry(&record, &[], &ours).own_network);
        // Publishing an IFAC is a separate flag.
        assert!(!entry(&record, &[], &ours).private_network);
    }

    #[test]
    fn own_network_entries_rank_before_trusted_ones() {
        let mut ours = server("Ours", "ours.example.org", 10);
        ours.network_id = [7; 16];
        let trusted = server("Trusted", "trusted.example.org", 10);
        let saved = Saved {
            network: Some([7; 16]),
            ..trusting()
        };
        let entries = listed(&[trusted, ours], &[], &saved, 100);
        assert_eq!(names(&entries), ["Ours", "Trusted"]);
        assert!(entries[0].own_network && entries[1].trusted);
    }

    #[test]
    fn joining_fills_in_the_published_ifac() {
        let mut record = server("Relay", "relay.example.org", 10);
        let open = ifac_of(&record);
        assert_eq!(open.ifac_enabled, Some(false));
        assert!(open.ifac_network_name.is_none() && open.ifac_passphrase.is_none());
        record.info.ifac_netname = Some("mesh".to_string());
        record.info.ifac_netkey = Some("secret words".to_string());
        let private = ifac_of(&record);
        assert_eq!(private.ifac_enabled, Some(true));
        assert_eq!(private.ifac_network_name.as_deref(), Some("mesh"));
        assert_eq!(
            private
                .ifac_passphrase
                .as_ref()
                .map(ratspeak_api::Secret::expose),
            Some("secret words")
        );
        assert!(entry(&record, &[], &Saved::default()).private_network);
    }

    #[test]
    fn entries_say_what_can_be_connected() {
        let none = Saved::default();
        let mut onion = server("Hidden", "abcdef.onion", 10);
        assert!(!entry(&onion, &[], &none).connectable);
        onion.info.reachable_on = Some("hidden.example.org".to_string());
        let open = entry(&onion, &[], &none);
        assert!(open.connectable && open.kind == "backbone" && open.status == "available");
        assert_eq!(open.publisher, hex::encode([9u8; 16]));
        let mut radio = server("Ridge LoRa", "x", 10);
        radio.info.interface_type = "RNodeInterface".to_string();
        radio.info.reachable_on = None;
        radio.info.port = None;
        radio.info.frequency = Some(915_000_000);
        radio.status = None;
        let row = entry(&radio, &[], &none);
        assert!(!row.connectable && row.kind == "radio" && row.status == "stale");
        assert_eq!(row.frequency, Some(915_000_000));
    }
}
