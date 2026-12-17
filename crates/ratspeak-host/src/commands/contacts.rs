//! Contact list + block list reads/writes + transport blackhole controls.

use std::sync::Arc;

use crate::State;
use ratspeak_api::contacts::{
    AddContactArgs, BlockContactArgs, BlockedContact, Contact, ContactAdded, ContactBlocked,
    ContactUnblocked, PathStatus, PeerRemoved, PeersUpdate, UnblockContactArgs,
};
use ratspeak_api::events;
use ratspeak_api::network::{BlackholeUpdate, BlackholesCleared, BlackholesPurged};

use crate::commands::shared::{
    TransportSender, broadcast_blackhole_update, filter_blackholed_dests, format_contacts_list,
    hex_to_array16, resolve_contact_identity_hash, snapshot_blackhole, snapshot_blackhole_on,
    transport_query, transport_query_on, transport_sender,
};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::helpers::{active_identity_id, sanitize_text, validate_hex};
use crate::state::AppState;

#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::ListContacts)]
pub async fn api_contacts(state: State<'_, Arc<AppState>>) -> AppResult<Vec<Contact>> {
    let identity_id = active_identity_id(&state);
    let id_for_db = identity_id.clone();
    let contacts = db::spawn_db(state.db.clone(), move |p| {
        db::get_all_contacts(&p, &id_for_db)
    })
    .await
    .unwrap_or_else(|_| {
        tracing::error!(reason = "task_panicked", "contacts db task panicked");
        Default::default()
    });
    Ok(format_contacts_list(contacts))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::ListBlockedContacts)]
pub async fn api_blocked_contacts(
    state: State<'_, Arc<AppState>>,
) -> AppResult<Vec<BlockedContact>> {
    let identity_id = active_identity_id(&state);
    let id_for_db = identity_id.clone();
    let blocked = db::spawn_db(state.db.clone(), move |p| {
        db::get_blocked_contacts(&p, &id_for_db)
    })
    .await
    .unwrap_or_else(|_| {
        tracing::error!(
            reason = "task_panicked",
            "blocked-contacts db task panicked"
        );
        Default::default()
    });

    // Build the dest-bytes list from rows, parsing hex once.
    let dest_bytes_list: Vec<[u8; 16]> = blocked
        .iter()
        .filter_map(|r| hex_to_array16(&r.hash))
        .collect();
    // Active blackholes for these dests (transport composes dest→identity→table).
    let mut active_set = filter_blackholed_dests(&state, dest_bytes_list).await;

    // Fallback for persisted blackholes after path/announce cache loss. Once a
    // peer is blackholed, future announces from that identity are dropped, and
    // a restart can leave only the SQLite identity_activity map plus the
    // transport blackhole table. The block-list shield still needs to surface
    // that network-level block so unblock can lift it.
    let blocked_hashes: Vec<String> = blocked.iter().map(|r| r.hash.clone()).collect();
    let identity_by_dest = {
        let hashes = blocked_hashes.clone();
        let identity_id = active_identity_id(&state);
        db::spawn_db(state.db.clone(), move |p| {
            db::identity_hashes_for_dests(&p, &identity_id, &hashes)
        })
        .await
        .unwrap_or_default()
    };
    if !identity_by_dest.is_empty() {
        let blackholed_ids: std::collections::HashSet<String> = snapshot_blackhole(&state)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|entry| entry.hash)
            .collect();
        for (dest, identity_hash) in identity_by_dest {
            if blackholed_ids.contains(&identity_hash) {
                active_set.insert(dest);
            }
        }
    }

    // Pending escalations (queued but waiting on first announce).
    let id_for_pending = identity_id.clone();
    let pending_rows = db::spawn_db(state.db.clone(), move |p| {
        db::list_pending_blackholes_for_identity(&p, &id_for_pending)
    })
    .await
    .unwrap_or_default();
    let pending_set: std::collections::HashSet<String> =
        pending_rows.into_iter().map(|r| r.dest_hash).collect();

    Ok(blocked
        .into_iter()
        .map(|record| BlockedContact {
            is_network_blocked: active_set.contains(&record.hash),
            is_blackhole_pending: pending_set.contains(&record.hash),
            record,
        })
        .collect())
}

/// Emit single-row `peers_updated` if visible, else `peer_removed`.
pub(crate) async fn emit_peer_delta_for(state: &Arc<AppState>, dest_hash: &str) {
    let identity_id = crate::helpers::active_identity_id(state);
    let row = read_peer_delta(state, &identity_id, dest_hash).await;
    emit_peer_delta(state, dest_hash, row);
}

async fn read_peer_delta(
    state: &AppState,
    identity_id: &str,
    dest_hash: &str,
) -> Option<db::PeerRow> {
    let key = dest_hash.to_string();
    let identity_id = identity_id.to_string();
    db::spawn_db(state.db.clone(), move |p| {
        db::get_peers_by_hashes(&p, &[key], &identity_id)
    })
    .await
    .unwrap_or_default()
    .into_iter()
    .next()
}

fn emit_peer_delta(state: &AppState, dest_hash: &str, row: Option<db::PeerRow>) {
    if let Some(row) = row {
        state.emit::<events::PeersUpdated>(&PeersUpdate {
            peers: vec![ratspeak_runtime::peer_view(row)],
        });
    } else {
        state.emit::<events::PeerRemoved>(&PeerRemoved {
            hash: dest_hash.to_string(),
        });
    }
}

pub(crate) const LXMF_ADDRESS_INVALID: &str =
    "Not a valid LXMF address. It's 32 characters, using 0-9 and a-f.";

#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::AddContact)]
pub async fn add_contact(
    state: State<'_, Arc<AppState>>,
    args: AddContactArgs,
) -> AppResult<ContactAdded> {
    let entered = sanitize_text(&args.hash, 128).to_ascii_lowercase();
    let display_name = args.display_name.as_deref().map(|s| sanitize_text(s, 64));

    if !validate_hex(&entered, 32, 32) {
        return Err(AppError::bad_request(LXMF_ADDRESS_INVALID));
    }

    let identity_id = active_identity_id(&state);
    if identity_id.is_empty() {
        return Err(AppError::conflict("No active identity"));
    }
    let dn = display_name.clone();
    let id_c = identity_id.clone();
    // An identity hash this identity has heard is saved as their LXMF address, never as a dead contact.
    let (contacts_list, dest_hash, from_identity) = db::spawn_db(state.db.clone(), move |p| {
        let (dh, from_identity) =
            ratspeak_runtime::messaging::resolve_lxmf_address(&p, &id_c, &entered);
        db::save_contact(&p, &dh, dn.as_deref(), "trusted", &id_c);
        let contacts = match p.get() {
            Ok(conn) => format_contacts_list(db::get_all_contacts_conn(&conn, &id_c)),
            Err(_) => Vec::<Contact>::new(),
        };
        (contacts, dh, from_identity)
    })
    .await
    .map_err(|_| AppError::internal("add_contact db task panicked"))?;

    state.emit::<events::ContactsUpdate>(&contacts_list);
    state.emit::<events::ContactAdded>(&ContactAdded {
        hash: dest_hash.clone(),
        display_name: Some(
            display_name
                .clone()
                .unwrap_or_else(|| dest_hash[..12.min(dest_hash.len())].to_string()),
        ),
        from_identity,
    });
    emit_peer_delta_for(&state, &dest_hash).await;
    Ok(ContactAdded {
        hash: dest_hash,
        display_name,
        from_identity,
    })
}

/// What a 32-character hash someone entered addresses: the same hash, or the
/// LXMF address of the heard identity it belongs to.
#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::ResolveLxmfAddress)]
pub async fn resolve_lxmf_address(
    state: State<'_, Arc<AppState>>,
    input: String,
) -> AppResult<ratspeak_api::contacts::ResolvedLxmfAddress> {
    let entered = sanitize_text(&input, 128).to_ascii_lowercase();
    if !validate_hex(&entered, 32, 32) {
        return Err(AppError::bad_request(LXMF_ADDRESS_INVALID));
    }
    let identity_id = active_identity_id(&state);
    let (address, from_identity) = db::spawn_db(state.db.clone(), move |p| {
        ratspeak_runtime::messaging::resolve_lxmf_address(&p, &identity_id, &entered)
    })
    .await
    .map_err(|_| AppError::internal("resolve_lxmf_address db task panicked"))?;
    Ok(ratspeak_api::contacts::ResolvedLxmfAddress {
        address,
        from_identity,
    })
}

#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::RemoveContact)]
pub async fn remove_contact(state: State<'_, Arc<AppState>>, hash: String) -> AppResult<()> {
    let dest_hash = sanitize_text(&hash, 128).to_ascii_lowercase();
    if !validate_hex(&dest_hash, 16, 64) {
        return Err(AppError::bad_request("Invalid hash for removal."));
    }

    let identity_id = active_identity_id(&state);
    let dh = dest_hash.clone();
    let id_c = identity_id.clone();
    let contacts_list = db::spawn_db(state.db.clone(), move |p| {
        let conn = match p.get() {
            Ok(c) => c,
            Err(_) => return Vec::<Contact>::new(),
        };
        conn.execute(
            "DELETE FROM contacts WHERE dest_hash = ?1 AND identity_id = ?2",
            rusqlite::params![dh, id_c],
        )
        .ok();
        let contacts = db::get_all_contacts_conn(&conn, &id_c);
        format_contacts_list(contacts)
    })
    .await
    .map_err(|_| AppError::internal("remove_contact db task panicked"))?;

    state.emit::<events::ContactsUpdate>(&contacts_list);
    emit_peer_delta_for(&state, &dest_hash).await;
    Ok(())
}

/// The identity a block or unblock is for, with its runtime's transport and
/// identity session, read together under the lifecycle lock. A switch waits
/// for this, and one asked for before a switch is refused; the network
/// queries then run off the lock, on that runtime's transport.
async fn contact_change_identity(
    state: &AppState,
    request_fence: crate::state::ActivityRequestFence,
) -> AppResult<(String, Option<TransportSender>, u64)> {
    let _identity = super::identity::acquire_identity_routine(state, request_fence).await?;
    Ok((
        active_identity_id(state),
        transport_sender(state),
        state.current_identity_session_generation(),
    ))
}

#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::BlockContact)]
pub async fn block_contact(
    state: State<'_, Arc<AppState>>,
    args: BlockContactArgs,
) -> AppResult<ContactBlocked> {
    let request_fence = state.activity_request_fence();
    let dest_hash = sanitize_text(&args.hash, 128).to_ascii_lowercase();
    if !validate_hex(&dest_hash, 16, 64) {
        return Err(AppError::bad_request("Invalid hash for blocking."));
    }
    let (identity_id, transport, generation) =
        contact_change_identity(&state, request_fence).await?;
    if identity_id.is_empty() {
        return Err(AppError::conflict("No active identity"));
    }
    let dh = dest_hash.clone();
    let id_c = identity_id.clone();
    let result = db::spawn_db(state.db.clone(), move |p| {
        let conn = p.get().ok()?;
        let display_name: String = conn
            .query_row(
                "SELECT display_name FROM contacts WHERE dest_hash = ?1 AND identity_id = ?2",
                rusqlite::params![dh, id_c],
                |row| row.get(0),
            )
            .unwrap_or_default();

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        conn.execute(
            "INSERT OR REPLACE INTO blocked_contacts (dest_hash, identity_id, display_name, blocked_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![dh, id_c, display_name, now],
        ).ok();
        conn.execute(
            "DELETE FROM contacts WHERE dest_hash = ?1 AND identity_id = ?2",
            rusqlite::params![dh, id_c],
        )
        .ok();

        let contacts = db::get_all_contacts_conn(&conn, &id_c);
        let contacts_list = format_contacts_list(contacts);
        drop(conn);
        // An earlier unblock's network lift must not undo this block.
        db::clear_pending_network_lift(&p, &id_c, &dh);
        Some((display_name, contacts_list))
    })
    .await
    .map_err(|_| AppError::internal("block_contact db task panicked"))?;

    let (display_name, contacts_list) =
        result.ok_or_else(|| AppError::database_unavailable("Contact DB unavailable"))?;

    // Manual reason + permanent TTL.
    //
    // The user typed an LXMF dest hash; the transport blackhole keys on
    // identity hash. Resolve via rsReticulum's recent_announces. If we have
    // never seen an announce for this contact, queue the request and let the
    // announce-handler escalate on first sighting.
    let mut blackholed = false;
    let mut blackhole_pending = false;
    let mut blackhole_entries = None;
    if let Some(input_bytes) = hex_to_array16(&dest_hash).filter(|_| args.escalate_to_blackhole) {
        use rns_transport::messages::{TransportQuery, TransportQueryResponse};
        if let Some(identity_hash) =
            resolve_contact_identity_hash(&state, transport.as_ref(), &dest_hash, input_bytes).await
        {
            let resp = transport_query_on(
                transport.as_ref(),
                TransportQuery::BlackholeIdentity {
                    hash: identity_hash,
                    ttl: None,
                    reason: rns_transport::blackhole::BlackholeReason::Manual,
                    reason_label: None,
                },
            )
            .await;
            blackholed = matches!(
                resp,
                Some(TransportQueryResponse::OptBoolResult(Some(true) | None))
            );
            if blackholed {
                // Clear any leftover pending row from a prior attempt.
                let dest_c = dest_hash.clone();
                let id_c = identity_id.clone();
                db::spawn_db(state.db.clone(), move |p| {
                    db::clear_pending_blackhole(&p, &dest_c, &id_c)
                })
                .await
                .ok();
                blackhole_entries = snapshot_blackhole_on(transport.as_ref()).await;
            } else if resp.is_none() {
                // Its runtime stopped first: the network block waits for that
                // identity's next sighting of the contact.
                let dest_c = dest_hash.clone();
                let id_c = identity_id.clone();
                blackhole_pending = db::spawn_db(state.db.clone(), move |p| {
                    db::enqueue_pending_blackhole(&p, &dest_c, &id_c, None, None)
                })
                .await
                .unwrap_or(false);
            }
        } else {
            let dest_c = dest_hash.clone();
            let id_c = identity_id.clone();
            blackhole_pending = db::spawn_db(state.db.clone(), move |p| {
                db::enqueue_pending_blackhole(&p, &dest_c, &id_c, None, None)
            })
            .await
            .unwrap_or(false);
        }
    }

    state.call_access_changed();
    let blocked = ContactBlocked {
        hash: dest_hash.clone(),
        display_name,
        blackholed,
        blackhole_pending,
    };
    // The block holds for its identity; once a switch has landed, the next
    // session's window hears nothing of it.
    let _identity = state.identity_switch_lock.lock_routine().await;
    if state.current_identity_session_generation() == generation {
        if let Some(entries) = blackhole_entries {
            state.emit::<events::BlackholeUpdate>(&BlackholeUpdate {
                entries: Some(entries),
                ..BlackholeUpdate::default()
            });
        }
        state.emit::<events::ContactsUpdate>(&contacts_list);
        state.emit::<events::ContactBlocked>(&blocked);
        state.emit::<events::PeerRemoved>(&PeerRemoved { hash: dest_hash });
        crate::commands::messaging::broadcast_conversations(Arc::clone(&state));
    }
    Ok(blocked)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::UnblockContact)]
pub async fn unblock_contact(
    state: State<'_, Arc<AppState>>,
    args: UnblockContactArgs,
) -> AppResult<ContactUnblocked> {
    let request_fence = state.activity_request_fence();
    let dest_hash = sanitize_text(&args.hash, 128).to_ascii_lowercase();
    if !validate_hex(&dest_hash, 16, 64) {
        return Err(AppError::bad_request("Invalid hash for unblocking."));
    }
    let (identity_id, transport, generation) =
        contact_change_identity(&state, request_fence).await?;
    let dh = dest_hash.clone();
    let id_c = identity_id.clone();
    let contacts_list = db::spawn_db(state.db.clone(), move |p| {
        let conn = match p.get() {
            Ok(c) => c,
            Err(_) => return Vec::<Contact>::new(),
        };
        conn.execute(
            "DELETE FROM blocked_contacts WHERE dest_hash = ?1 AND identity_id = ?2",
            rusqlite::params![dh, id_c],
        )
        .ok();
        let contacts = db::get_all_contacts_conn(&conn, &id_c);
        format_contacts_list(contacts)
    })
    .await
    .map_err(|_| AppError::internal("unblock_contact db task panicked"))?;

    let mut pending_cleared = false;
    let mut lift = None;
    let mut blackhole_entries = None;
    let lift_input = hex_to_array16(&dest_hash).filter(|_| args.also_remove_blackhole);
    if let Some(input_bytes) = lift_input {
        // Always clear the pending row first so the announce-handler retry
        // does not re-escalate after we just lifted.
        let dest_c = dest_hash.clone();
        let id_c = identity_id.clone();
        pending_cleared = db::spawn_db(state.db.clone(), move |p| {
            db::clear_pending_blackhole(&p, &dest_c, &id_c)
        })
        .await
        .unwrap_or(false);
        lift = ratspeak_runtime::blackhole::lift_network_block(
            &state,
            transport.as_ref(),
            &dest_hash,
            input_bytes,
        )
        .await;
        if lift == Some(true) || pending_cleared {
            blackhole_entries = snapshot_blackhole_on(transport.as_ref()).await;
        }
    }
    let peer = read_peer_delta(&state, &identity_id, &dest_hash).await;

    if let Some(input_bytes) = lift_input.filter(|_| lift.is_none()) {
        // Its runtime stopped first. While the identity is still the active
        // one, lift through its live runtime, read with it under the lock;
        // otherwise once one is up. The lift itself runs off the lock.
        let live = {
            let _identity = state.identity_switch_lock.lock_routine().await;
            (active_identity_id(&state) == identity_id)
                .then(|| transport_sender(&state))
                .flatten()
        };
        // Pending until it lands: a block made from now on cancels it like any
        // pending lift, and one made since keeps its network block.
        let dest_c = dest_hash.clone();
        let id_c = identity_id.clone();
        let wanted = db::spawn_db(state.db.clone(), move |p| {
            db::queue_pending_network_lift(&p, &id_c, &dest_c);
            let blocked = db::is_blocked(&p, &dest_c, &id_c);
            if blocked {
                db::clear_pending_network_lift(&p, &id_c, &dest_c);
            }
            !blocked
        })
        .await
        .unwrap_or(false);
        if let Some(live) = live.filter(|_| wanted) {
            lift = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                ratspeak_runtime::blackhole::lift_network_block(
                    &state,
                    Some(&live),
                    &dest_hash,
                    input_bytes,
                ),
            )
            .await
            .ok()
            .flatten();
            if lift.is_some() {
                let dest_c = dest_hash.clone();
                let id_c = identity_id.clone();
                db::spawn_db(state.db.clone(), move |p| {
                    db::clear_pending_network_lift(&p, &id_c, &dest_c)
                })
                .await
                .ok();
            }
        }
    }
    let unblackholed = lift == Some(true);
    state.call_access_changed();

    let unblocked = ContactUnblocked {
        hash: dest_hash.clone(),
        unblackholed,
        pending_cleared,
    };
    // As a block: nothing reaches the next session's window.
    let _identity = state.identity_switch_lock.lock_routine().await;
    if state.current_identity_session_generation() == generation {
        if let Some(entries) = blackhole_entries {
            state.emit::<events::BlackholeUpdate>(&BlackholeUpdate {
                entries: Some(entries),
                ..BlackholeUpdate::default()
            });
        }
        state.emit::<events::ContactsUpdate>(&contacts_list);
        state.emit::<events::ContactUnblocked>(&unblocked);
        emit_peer_delta(&state, &dest_hash, peer);
        crate::commands::messaging::broadcast_conversations(Arc::clone(&state));
    }
    Ok(unblocked)
}

/// Flushes every entry whose reason is not `Manual`.
#[ratspeak_host_macros::command(contract = ratspeak_api::network::ClearSystemBlackholes)]
pub async fn clear_system_blackholes(
    state: State<'_, Arc<AppState>>,
) -> AppResult<BlackholesCleared> {
    use rns_transport::messages::{TransportQuery, TransportQueryResponse};
    let resp = transport_query(&state, TransportQuery::ClearSystemBlackholes).await;
    let cleared = match resp {
        Some(TransportQueryResponse::IntResult(n)) => n,
        _ => 0,
    };
    if cleared > 0 {
        broadcast_blackhole_update(&state).await;
    }
    Ok(BlackholesCleared { cleared })
}

#[ratspeak_host_macros::command(contract = ratspeak_api::contacts::CheckContactStatus)]
pub async fn check_contact_status(
    state: State<'_, Arc<AppState>>,
) -> AppResult<std::collections::BTreeMap<String, PathStatus>> {
    let identity_id = active_identity_id(&state);
    let st: Arc<AppState> = Arc::clone(&state);
    let id_c = identity_id.clone();
    let status = tokio::task::spawn_blocking(move || {
        if let Ok(lxmf) = st.lxmf.lock() {
            lxmf.as_ref()
                .map(|mgr| mgr.check_contacts_identity_status(&st.db, &id_c))
        } else {
            None
        }
    })
    .await
    .unwrap_or(None);
    Ok(status.unwrap_or_default())
}

/// Drop every Manual blackhole entry whose identity hash is not currently
/// backed by a known announce. Useful after pre-fix builds populated the
/// table with LXMF-dest-hash bytes that can never match an announcer.
/// May also remove legit-but-unseen entries — frontends should warn the user
/// before invoking.
#[ratspeak_host_macros::command(contract = ratspeak_api::network::PurgeUnverifiedBlackholes)]
pub async fn purge_unverified_blackholes(
    state: State<'_, Arc<AppState>>,
) -> AppResult<BlackholesPurged> {
    use rns_transport::messages::{TransportQuery, TransportQueryResponse};
    let resp = transport_query(&state, TransportQuery::PurgeUnverifiedBlackholes).await;
    let purged = match resp {
        Some(TransportQueryResponse::IntResult(n)) => n,
        _ => 0,
    };
    if purged > 0 {
        broadcast_blackhole_update(&state).await;
    }
    Ok(BlackholesPurged { purged })
}
