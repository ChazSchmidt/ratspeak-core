//! Cookie-authenticated, CSRF-bound events and replay. Calls/files use HTTPS;
//! no credential is put in a WebSocket URL, replay cursor or event payload.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::StreamExt;
use ratspeak_ipc::Cursor;
use ratspeak_runtime::browser_access::{AccessError, BrowserPermit};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::routes::{self, WebError};
use super::{Context, WEB_PROTOCOL};

const SUBPROTOCOL: &str = "ratspeak.web.v1";

pub(super) async fn upgrade(
    State(context): State<Arc<Context>>,
    headers: HeaderMap,
    socket: WebSocketUpgrade,
) -> Result<Response, WebError> {
    let (permit, _) = routes::authenticate(&context, &headers).await?;
    let protocols = headers
        .get_all("sec-websocket-protocol")
        .iter()
        .map(|value| {
            value
                .to_str()
                .map_err(|_| WebError::from(AccessError::Unauthorized))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let protocols = protocols
        .iter()
        .flat_map(|value| value.split(',').map(str::trim))
        .collect::<Vec<_>>();
    if protocols.len() != 2 || !protocols.contains(&SUBPROTOCOL) {
        return Err(WebError::new(
            StatusCode::BAD_REQUEST,
            "protocol_mismatch",
            "Update Ratspeak Messenger and reload the page".into(),
        ));
    }
    let csrf = protocols
        .iter()
        .find_map(|protocol| protocol.strip_prefix("csrf."))
        .ok_or(AccessError::Unauthorized)?;
    {
        let _identity = context.state.identity_switch_lock.lock_routine().await;
        context
            .state
            .browser_access
            .check_csrf(&routes::scope(&context)?, &permit, csrf)?;
    }
    Ok(socket
        .protocols([SUBPROTOCOL])
        .max_message_size(4096)
        .max_frame_size(4096)
        .on_upgrade(move |socket| connected(context, permit, socket)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    #[serde(rename = "type")]
    kind: String,
    protocol: u8,
    api: String,
    after: Option<Cursor>,
}

async fn connected(context: Arc<Context>, permit: BrowserPermit, mut socket: WebSocket) {
    let first = tokio::time::timeout(Duration::from_secs(5), socket.next()).await;
    let Ok(Some(Ok(Message::Text(text)))) = first else {
        return;
    };
    let Ok(hello) = serde_json::from_str::<Hello>(&text) else {
        close(&mut socket, 1002, "Invalid hello").await;
        return;
    };
    if hello.kind != "hello"
        || hello.protocol != WEB_PROTOCOL
        || hello.api != ratspeak_api::API_VERSION.to_string()
        || hello
            .after
            .as_ref()
            .is_some_and(|cursor| cursor.epoch.len() > 64)
    {
        close(&mut socket, 1002, "Update Ratspeak Messenger and reload").await;
        return;
    }
    let Ok(subscription) = context.remote.subscribe(&permit, hello.after.as_ref()) else {
        close(&mut socket, 4001, "Pair again on the host computer").await;
        return;
    };
    let (epoch, igen, rgen) = context.bus.generations();
    if !send(
        &context,
        &permit,
        &mut socket,
        json!({"type":"ready", "protocol":WEB_PROTOCOL, "epoch":epoch, "igen":igen, "rgen":rgen}),
    )
    .await
    {
        return;
    }
    match subscription.replay {
        Ok(events) => {
            for event in events {
                match context.remote.project_event(&permit, &event) {
                    Ok(Some(event)) => {
                        if !send(
                            &context,
                            &permit,
                            &mut socket,
                            json!({"type":"event", "event":event}),
                        )
                        .await
                        {
                            return;
                        }
                    }
                    Ok(None) => {}
                    Err(_) => return,
                }
            }
        }
        Err(reason) => {
            if !send(
                &context,
                &permit,
                &mut socket,
                json!({"type":"resync", "reason":reason}),
            )
            .await
            {
                return;
            }
        }
    }
    let mut live = subscription.live;
    let mut authority = context.state.browser_access.subscribe_authority();
    let mut stopped = context.stopped.clone();
    let mut expiry = tokio::time::interval(Duration::from_secs(2));
    let mut ping = tokio::time::interval(Duration::from_secs(20));
    let mut last_received = tokio::time::Instant::now();
    loop {
        tokio::select! {
            biased;
            _ = stopped.changed() => break,
            _ = authority.changed() => {
                if !routes::current(&context) || context.remote.check(&permit).is_err() { break; }
            }
            _ = expiry.tick() => {
                if !routes::current(&context) || context.remote.check(&permit).is_err() { break; }
                if last_received.elapsed() > Duration::from_secs(60) { return; }
            }
            _ = ping.tick() => {
                if !matches!(tokio::time::timeout(Duration::from_secs(5), socket.send(Message::Ping(Vec::new().into()))).await, Ok(Ok(()))) { return; }
            }
            received = socket.next() => match received {
                Some(Ok(Message::Pong(_))) | Some(Ok(Message::Ping(_))) => last_received = tokio::time::Instant::now(),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                _ => { close(&mut socket, 1002, "Events only; use the HTTPS API for calls").await; return; }
            },
            event = live.recv() => match event {
                Ok(event) => match context.remote.project_event(&permit, &event) {
                    Ok(Some(event)) => if !send(&context, &permit, &mut socket, json!({"type":"event", "event":event})).await { return; },
                    Ok(None) => {},
                    Err(_) => break,
                },
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if !send(&context, &permit, &mut socket, json!({"type":"resync", "reason":"gap"})).await { return; }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
    close(&mut socket, 4001, "Pair again on the host computer").await;
}

async fn send(
    context: &Context,
    permit: &BrowserPermit,
    socket: &mut WebSocket,
    mut value: Value,
) -> bool {
    let encoded = serde_json::to_string(&value);
    ratspeak_ipc::scrub(&mut value);
    let Ok(encoded) = encoded else {
        return false;
    };
    if encoded.len() > 4 * 1024 * 1024 {
        return false;
    }
    let mut authority = context.state.browser_access.subscribe_authority();
    let mut stopped = context.stopped.clone();
    if !routes::current(context) || context.remote.check(permit).is_err() {
        return false;
    }
    let sending = socket.send(Message::Text(encoded.into()));
    tokio::pin!(sending);
    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            result = &mut sending => return result.is_ok(),
            _ = &mut deadline => return false,
            _ = stopped.changed() => return false,
            _ = authority.changed() => {
                if !routes::current(context) || context.remote.check(permit).is_err() { return false; }
            }
        }
    }
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        socket.send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))),
    )
    .await;
}
