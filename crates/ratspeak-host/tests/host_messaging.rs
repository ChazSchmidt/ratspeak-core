//! Two `ratspeakd` processes exchange messages over loopback TCP, one
//! of them over a Reticulum Link, driven only through the IPC surface the apps
//! use. No Tauri anywhere. The runtime keeps process-wide state, so each host
//! gets its own process, as in production.

use std::collections::BTreeSet;
use std::time::Duration;

use ratspeak_ipc_client::api::contacts::GetPeersSnapshot;
use ratspeak_ipc_client::api::messaging::{
    ConversationByDestination, GetConversation, GetFileMetadata, ListConversations, ReadFileChunk,
    SearchMessages, SendLxmfArgs, SendMessage,
};
use ratspeak_ipc_client::{ClientKind, HostClient, Incoming};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio::time::{Instant, timeout};

#[path = "support/events.rs"]
mod support;

#[path = "support/hosts.rs"]
mod hosts;
use hosts::{CALL, SETUP, call, connect, daemon, link_over_loopback, set_up};

const DELIVERY: Duration = Duration::from_secs(90);

/// A profile with no interfaces yet whose announces take a cheap stamp: a debug
/// build makes the default value slowly, and these tests run hosts side by side.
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

/// A typed reply decodes the host's own JSON and encodes it back unchanged.
async fn round_trips<C>(client: &HostClient, command: C) -> C::Reply
where
    C: ratspeak_ipc_client::api::Command,
    C::Reply: serde::Serialize,
{
    let raw = call(client, C::NAME, serde_json::to_value(&command).unwrap()).await;
    let typed: C::Reply = serde_json::from_value(raw.clone())
        .unwrap_or_else(|error| panic!("{} does not decode: {error}", C::NAME));
    assert_eq!(
        serde_json::to_value(&typed).unwrap(),
        raw,
        "{} encodes differently",
        C::NAME
    );
    typed
}

/// Announce Bob and send `text` from Alice until Bob's messenger receives it:
/// the message, and the attention reported for it ahead of it, if any.
async fn deliver(
    bob_network: &HostClient,
    alice_messenger: &HostClient,
    bob_events: &mut Receiver<Incoming>,
    bob_seen: &mut BTreeSet<String>,
    bob_lxmf: &str,
    text: &str,
    delivery_method: Option<&str>,
) -> (Value, Option<Value>) {
    timeout(DELIVERY, async {
        let mut last_attempt: Option<Instant> = None;
        let mut attention = None;
        loop {
            // Announce and send until Alice has a path; LXMF retries itself
            // once the message is queued.
            if last_attempt.is_none_or(|at| at.elapsed() > Duration::from_secs(10)) {
                call(bob_network, "trigger_announce", json!({})).await;
                let send = SendMessage {
                    args: SendLxmfArgs {
                        dest_hash: bob_lxmf.to_owned(),
                        content: text.into(),
                        title: None,
                        delivery_method: delivery_method.map(str::to_owned),
                        client_msg_id: None,
                        identity_hash: None,
                        renderer: None,
                        thread: None,
                    },
                };
                timeout(CALL, alice_messenger.invoke(&send))
                    .await
                    .expect("send_lxmf_message did not answer")
                    .expect("send_lxmf_message failed");
                last_attempt = Some(Instant::now());
            }
            match timeout(Duration::from_secs(1), bob_events.recv()).await {
                Ok(Some(Incoming::Event(event))) => {
                    // Live events off a real network decode as their contract types.
                    support::round_trips(&event);
                    if event.name == "lxmf_message" && event.payload.to_string().contains(text) {
                        return (event.payload, attention);
                    }
                    if event.name == "attention" && event.payload["text"] == text {
                        attention = Some(event.payload.clone());
                    }
                    bob_seen.insert(event.name);
                }
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => panic!("Bob's event stream ended"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Bob never received {text:?}"))
}

/// Stage, prepare and send a photo as the messenger does; returns the stored name
/// the send answered with.
async fn send_photo(messenger: &HostClient, peer: &str) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD as B64};
    // Noise, so the JPEG spans several stream chunks.
    let (width, height) = (1200u32, 900u32);
    let mut bmp = b"BM".to_vec();
    bmp.extend_from_slice(&(54 + width * height * 3).to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&width.to_le_bytes());
    bmp.extend_from_slice(&height.to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&[0; 24]);
    let mut seed = 0x2545_f491_u32;
    bmp.extend((0..width * height * 3).map(|_| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as u8
    }));

    let begun = call(
        messenger,
        "begin_attachment_stage",
        json!({ "args": { "file_name": "photo.bmp", "mime": "image/bmp", "declared_size": bmp.len(), "is_image": true } }),
    )
    .await;
    let token = begun["token"].as_str().unwrap().to_owned();
    let chunk = begun["chunk_bytes"].as_u64().unwrap() as usize;
    for (index, part) in bmp.chunks(chunk).enumerate() {
        call(
            messenger,
            "append_attachment_stage",
            json!({ "args": { "token": token, "offset": index * chunk, "data_base64": B64.encode(part) } }),
        )
        .await;
    }
    call(
        messenger,
        "inspect_image_attachment_stage",
        json!({ "args": { "token": token } }),
    )
    .await;
    let prepared = call(
        messenger,
        "prepare_image_attachment_stage",
        json!({ "args": { "token": token, "profile": "medium" } }),
    )
    .await;
    let sent = call(
        messenger,
        "send_lxmf_with_staged_attachment",
        json!({ "args": { "dest_hash": peer, "staging_token": token, "client_msg_id": "out_0123456789abcdef0123456789abcdef" } }),
    )
    .await;
    let outcome: ratspeak_ipc_client::api::messaging::SendOutcome =
        serde_json::from_value(sent.clone()).unwrap();
    let file = outcome.file.expect("the send names the file it stored");
    assert_eq!(file.filename, prepared["file_name"], "{sent}");
    let stored = file.stored_name.expect("a stored name");
    let metadata = round_trips(
        messenger,
        GetFileMetadata {
            stored_name: stored.clone(),
        },
    )
    .await;
    assert_eq!(metadata.size, prepared["size"].as_u64().unwrap());
    assert!(metadata.inline_image);
    assert!(
        metadata.size > metadata.chunk_bytes as u64,
        "the photo spans several chunks"
    );
    stored
}

/// A stored file, read as the messenger streams it.
async fn read_file(messenger: &HostClient, stored_name: &str) -> Vec<u8> {
    let metadata = round_trips(
        messenger,
        GetFileMetadata {
            stored_name: stored_name.to_owned(),
        },
    )
    .await;
    let mut bytes = Vec::new();
    while (bytes.len() as u64) < metadata.size {
        let length = (metadata.size - bytes.len() as u64).min(metadata.chunk_bytes as u64) as usize;
        let chunk = timeout(
            CALL,
            messenger.invoke_bytes(&ReadFileChunk {
                stored_name: stored_name.to_owned(),
                offset: bytes.len() as u64,
                length,
            }),
        )
        .await
        .expect("a chunk did not answer")
        .expect("a chunk failed");
        assert_eq!(chunk.len(), length);
        bytes.extend(chunk);
    }
    assert_eq!(&bytes[..2], &[0xff, 0xd8], "a JPEG");
    bytes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_hosts_exchange_a_message_without_tauri() {
    let (root_a, root_b) = (quiet_root(), quiet_root());
    let (alice, bob) = (daemon(root_a.path()), daemon(root_b.path()));
    let (alice_network, _a) = connect(root_a.path(), ClientKind::NetworkApp).await;
    let (bob_network, _b) = connect(root_b.path(), ClientKind::NetworkApp).await;
    // On screen, as a window is: a host nobody shows polls its network slowly.
    for client in [&alice_network, &bob_network] {
        client.set_visibility(true).await.unwrap();
    }

    let alice_lxmf = set_up(&alice_network, "Alice").await;
    let bob_lxmf = set_up(&bob_network, "Bob").await;

    link_over_loopback(&alice_network, &bob_network).await;

    let (bob_messenger, mut bob_events) = connect(root_b.path(), ClientKind::Messenger).await;
    hosts::subscribed(&bob_messenger).await;
    let (alice_messenger, mut alice_events) = connect(root_a.path(), ClientKind::Messenger).await;
    hosts::subscribed(&alice_messenger).await;

    let text = "hello across the split";
    let mut bob_seen = BTreeSet::new();
    let (delivered, attention) = deliver(
        &bob_network,
        &alice_messenger,
        &mut bob_events,
        &mut bob_seen,
        &bob_lxmf,
        text,
        None,
    )
    .await;
    assert!(delivered.to_string().contains(text));
    // The host reports the message and alerts no one; the messenger words it.
    let attention = attention.expect("Bob's messenger got no attention for the message");
    assert_eq!(attention["kind"], "message");
    assert_eq!(attention["source"], alice_lxmf.as_str());
    assert_eq!(attention["attachment"], false);
    assert!(
        attention["name"]
            .as_str()
            .is_some_and(|name| !name.is_empty())
    );
    // Live network state reaches Bob's messenger typed as well.
    timeout(SETUP, async {
        while !["network_status", "peers_updated"]
            .iter()
            .all(|name| bob_seen.contains(*name))
        {
            match bob_events.recv().await {
                Some(Incoming::Event(event)) => {
                    support::round_trips(&event);
                    bob_seen.insert(event.name);
                }
                Some(_) => {}
                None => panic!("Bob's event stream ended"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Bob saw no live stats or peers among {bob_seen:?}"));
    let mut steps = 0;
    while let Ok(Incoming::Event(event)) = alice_events.try_recv() {
        support::round_trips(&event);
        steps += usize::from(event.name == "lxmf_step");
    }
    assert!(steps > 0, "Alice saw no delivery steps");

    // Real rows now exist on both sides; each decodes as its contract type.
    for (messenger, peer) in [(&bob_messenger, &alice_lxmf), (&alice_messenger, &bob_lxmf)] {
        assert!(
            !round_trips(messenger, ListConversations {})
                .await
                .is_empty()
        );
        let messages = round_trips(
            messenger,
            ConversationByDestination {
                dest_hash: peer.clone(),
            },
        )
        .await;
        assert!(messages.iter().any(|message| message.content == text));
        round_trips(
            messenger,
            GetConversation {
                hash: peer.clone(),
                thread: None,
            },
        )
        .await;
        round_trips(
            messenger,
            SearchMessages {
                q: Some("split".into()),
            },
        )
        .await;
        round_trips(messenger, GetPeersSnapshot {}).await;
    }

    // A direct send crosses a Reticulum Link, and Alice sees which one.
    let direct = "hello over a link";
    deliver(
        &bob_network,
        &alice_messenger,
        &mut bob_events,
        &mut bob_seen,
        &bob_lxmf,
        direct,
        Some("direct"),
    )
    .await;
    timeout(SETUP, async {
        loop {
            match alice_events.recv().await {
                Some(Incoming::Event(event)) => {
                    support::round_trips(&event);
                    if event.name == "lxmf_delivery_progress"
                        && event.payload["method"] == "direct"
                        && event.payload["link_id"].is_string()
                    {
                        return;
                    }
                }
                Some(_) => {}
                None => panic!("Alice's event stream ended"),
            }
        }
    })
    .await
    .expect("Alice saw no delivery over a link");

    // A photo: the send names the file the host stored, it streams back to the
    // messenger whole, and Bob's copy is the same bytes.
    let photo = send_photo(&alice_messenger, &bob_lxmf).await;
    let sent = read_file(&alice_messenger, &photo).await;
    let received = timeout(DELIVERY, async {
        loop {
            match bob_events.recv().await {
                Some(Incoming::Event(event)) => {
                    support::round_trips(&event);
                    if event.name == "lxmf_message"
                        && let Some(stored) = event.payload["image"]["stored_name"].as_str()
                    {
                        return stored.to_owned();
                    }
                }
                Some(_) => {}
                None => panic!("Bob's event stream ended"),
            }
        }
    })
    .await
    .expect("Bob never received the photo");
    assert!(
        read_file(&bob_messenger, &received).await == sent,
        "Bob's photo differs from the one Alice stored"
    );

    for (network, mut daemon) in [(alice_network, alice), (bob_network, bob)] {
        network.shutdown_host("test").await.unwrap();
        let stopped =
            tokio::task::spawn_blocking(move || daemon.0.wait().map(|status| (status, daemon)))
                .await
                .unwrap()
                .unwrap();
        assert!(stopped.0.success(), "a host did not stop cleanly");
    }
}

/// A route an announce brings reaches a messenger on screen as a delta it
/// applies to its index. No revision it hears ever runs ahead of that index,
/// so it never reloads it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_announced_route_reaches_a_visible_messenger_as_a_delta() {
    use ratspeak_ipc_client::api::network::{GetPathIndex, PathIndexDelta};

    let (root_a, root_b) = (quiet_root(), quiet_root());
    let (_alice, _bob) = (daemon(root_a.path()), daemon(root_b.path()));
    let (alice_network, _a) = connect(root_a.path(), ClientKind::NetworkApp).await;
    let (bob_network, _b) = connect(root_b.path(), ClientKind::NetworkApp).await;
    for client in [&alice_network, &bob_network] {
        client.set_visibility(true).await.unwrap();
    }
    set_up(&alice_network, "Alice").await;
    let bob_lxmf = set_up(&bob_network, "Bob").await;

    let (messenger, mut events) = connect(root_a.path(), ClientKind::Messenger).await;
    hosts::subscribed(&messenger).await;
    messenger.set_visibility(true).await.unwrap();
    let mut index = round_trips(&messenger, GetPathIndex {}).await;
    link_over_loopback(&alice_network, &bob_network).await;

    timeout(DELIVERY, async {
        let mut last_announce: Option<Instant> = None;
        let mut applied = 0;
        loop {
            if last_announce.is_none_or(|at| at.elapsed() > Duration::from_secs(10)) {
                call(&bob_network, "trigger_announce", json!({})).await;
                last_announce = Some(Instant::now());
            }
            let event = match timeout(Duration::from_secs(1), events.recv()).await {
                Ok(Some(Incoming::Event(event))) => event,
                Ok(Some(Incoming::Resync { reason, .. })) => panic!("resynced: {reason:?}"),
                Ok(Some(Incoming::Closed) | None) => panic!("Alice's events ended"),
                Ok(Some(Incoming::Stream { .. })) | Err(_) => continue,
            };
            match event.name.as_str() {
                "path_index_delta" => {
                    let delta: PathIndexDelta = serde_json::from_value(event.payload).unwrap();
                    // Folded before the index was read.
                    if delta.revision <= index.revision {
                        continue;
                    }
                    assert!(
                        index.apply(&delta),
                        "a delta from {} missed the index at {}",
                        delta.base,
                        index.revision
                    );
                    applied += 1;
                }
                "network_reach" | "stats_update" => {
                    let named = event.payload["path_index_revision"].as_u64().unwrap();
                    // Replayed snapshots come first and may be older.
                    if applied == 0 && named < index.revision {
                        continue;
                    }
                    assert_eq!(
                        named, index.revision,
                        "{} named a revision the index never reached by a delta",
                        event.name
                    );
                    if index.entries.contains_key(&bob_lxmf) {
                        return;
                    }
                }
                _ => {}
            }
        }
    })
    .await
    .expect("Bob's route never reached Alice's messenger as a delta");
}
