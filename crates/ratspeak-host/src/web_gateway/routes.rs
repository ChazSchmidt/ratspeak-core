use std::io;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ratspeak_api::Secret;
use ratspeak_api::browser::BrowserTransport;
use ratspeak_runtime::browser_access::{AccessError, BrowserPermit, BrowserScope, policy};
use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::listener::Peer;
use super::{Context, WEB_PROTOCOL};
use crate::Reply;

pub(super) struct WebError(pub StatusCode, pub String, pub String);

impl WebError {
    pub(super) fn new(status: StatusCode, code: impl Into<String>, message: String) -> Self {
        Self(status, code.into(), message)
    }
}

impl From<AccessError> for WebError {
    fn from(error: AccessError) -> Self {
        let (status, code) = match error {
            AccessError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            AccessError::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            AccessError::Busy => (StatusCode::TOO_MANY_REQUESTS, "busy"),
            AccessError::Invalid(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            _ => (StatusCode::SERVICE_UNAVAILABLE, "host_unavailable"),
        };
        Self(status, code.into(), error.to_string())
    }
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "code": self.1, "message": self.2 }))).into_response()
    }
}

type Result<T> = std::result::Result<T, WebError>;
const PRESENTATION_COMMANDS: &[&str] = &["api_channel_share", "api_preview_channel_share"];

pub(super) fn router(context: Arc<Context>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/pair", get(pair_page))
        .route("/_gateway/pair.js", get(pair_script))
        .route("/_gateway/info", get(info))
        .route("/_gateway/pair", post(request_pairing))
        .route("/_gateway/pending", get(pending))
        .route("/_gateway/exchange", post(exchange))
        .route("/_gateway/session", get(session))
        .route("/_gateway/logout", post(logout))
        .route("/_gateway/activity", post(activity))
        .route("/_gateway/call/{name}", post(call))
        .route("/_gateway/events", get(super::websocket::upgrade))
        .fallback(get(asset))
        .layer(DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(context.clone(), boundary))
        .with_state(context)
}

pub(super) fn current(context: &Context) -> bool {
    !*context.stopped.borrow()
        && context
            .state
            .browser_access
            .is_current_configuration(&context.configuration)
}

async fn boundary(State(context): State<Arc<Context>>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let requires_origin = request.method() != Method::GET && request.method() != Method::HEAD
        || path == "/_gateway/events";
    let checked = if !current(&context) {
        Err(WebError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "host_unavailable",
            "Browser access has stopped".into(),
        ))
    } else {
        validate_boundary(
            &context,
            request.headers(),
            requires_origin,
            path.starts_with("/_gateway/"),
        )
    };
    let mut response = match checked {
        Err(error) => error.into_response(),
        Ok(()) => tokio::time::timeout(Duration::from_secs(30), next.run(request))
            .await
            .unwrap_or_else(|_| {
                WebError::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "timeout",
                    "The browser request timed out".into(),
                )
                .into_response()
            }),
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    let websocket_origin = context.origin.replacen("http", "ws", 1);
    let csp = format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; media-src 'self' blob: data:; font-src 'self'; connect-src 'self' {websocket_origin}; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; worker-src 'none'"
    );
    if let Ok(csp) = HeaderValue::from_str(&csp) {
        headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    response
}

fn validate_boundary(
    context: &Context,
    headers: &HeaderMap,
    require_origin: bool,
    api: bool,
) -> Result<()> {
    let hosts = headers.get_all(header::HOST).iter().collect::<Vec<_>>();
    if hosts.len() != 1 || hosts[0].to_str().ok() != Some(context.authority.as_str()) {
        return Err(WebError::new(
            StatusCode::MISDIRECTED_REQUEST,
            "wrong_host",
            "Use the browser address shown in Ratspeak Core".into(),
        ));
    }
    let origins = headers.get_all(header::ORIGIN).iter().collect::<Vec<_>>();
    if origins.len() > 1
        || (require_origin && origins.is_empty())
        || origins
            .first()
            .is_some_and(|origin| origin.to_str().ok() != Some(context.origin.as_str()))
        || (api
            && headers
                .get("sec-fetch-site")
                .is_some_and(|site| site == "cross-site"))
    {
        return Err(WebError::new(
            StatusCode::FORBIDDEN,
            "wrong_origin",
            "This request must come from the gateway page".into(),
        ));
    }
    Ok(())
}

pub(super) fn cookie(context: &Context, headers: &HeaderMap, pending: bool) -> Result<Secret> {
    let name = context
        .state
        .browser_access
        .cookie_name(context.transport(), pending);
    let mut found = None;
    for header in headers.get_all(header::COOKIE) {
        let raw = header
            .to_str()
            .map_err(|_| WebError::from(AccessError::Unauthorized))?;
        for pair in raw.split(';') {
            let Some((key, value)) = pair.trim().split_once('=') else {
                continue;
            };
            if key == name {
                if found.is_some() {
                    return Err(AccessError::Unauthorized.into());
                }
                found = Some(Secret::new(value.to_owned()));
            }
        }
    }
    found.ok_or_else(|| AccessError::Unauthorized.into())
}

pub(super) fn scope(context: &Context) -> Result<BrowserScope> {
    if !current(context) {
        return Err(AccessError::Unauthorized.into());
    }
    context
        .state
        .browser_scope()
        .ok_or_else(|| AccessError::Unauthorized.into())
}

pub(super) async fn authenticate(
    context: &Context,
    headers: &HeaderMap,
) -> Result<(BrowserPermit, Secret)> {
    let cookie = cookie(context, headers, false)?;
    let _identity = context.state.identity_switch_lock.lock_routine().await;
    let scope = scope(context)?;
    context
        .state
        .browser_access
        .authenticate(&scope, cookie.expose(), context.transport())
        .map_err(Into::into)
}

fn csrf(headers: &HeaderMap) -> Result<&str> {
    let mut tokens = headers.get_all("x-ratspeak-csrf").iter();
    let token = tokens
        .next()
        .and_then(|token| token.to_str().ok())
        .ok_or(AccessError::Unauthorized)?;
    if tokens.next().is_some() {
        return Err(AccessError::Unauthorized.into());
    }
    Ok(token)
}

async fn authorize(context: &Context, headers: &HeaderMap) -> Result<BrowserPermit> {
    let (permit, _) = authenticate(context, headers).await?;
    let _identity = context.state.identity_switch_lock.lock_routine().await;
    let scope = scope(context)?;
    context
        .state
        .browser_access
        .check_csrf(&scope, &permit, csrf(headers)?)
        .map_err(WebError::from)?;
    Ok(permit)
}

fn set_cookie(
    context: &Context,
    value: &Secret,
    pending: bool,
    clear: bool,
) -> Result<HeaderValue> {
    let name = context
        .state
        .browser_access
        .cookie_name(context.transport(), pending);
    let secure = if context.transport() == BrowserTransport::Http {
        ""
    } else {
        "; Secure"
    };
    let age = if clear {
        "; Max-Age=0"
    } else if pending {
        "; Max-Age=300"
    } else {
        ""
    };
    HeaderValue::from_str(&format!(
        "{name}={}; Path=/; HttpOnly; SameSite=Strict{secure}{age}",
        value.expose()
    ))
    .map_err(|_| {
        WebError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "The browser cookie could not be created".into(),
        )
    })
}

async fn index(State(context): State<Arc<Context>>, headers: HeaderMap) -> Response {
    if authenticate(&context, &headers).await.is_err() {
        return Redirect::to("/pair").into_response();
    }
    asset_response(&context, "index.html")
}

async fn pair_page() -> Response {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        include_str!("pair.html"),
    )
        .into_response()
}

async fn pair_script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("pair.js"),
    )
        .into_response()
}

async fn asset(State(context): State<Arc<Context>>, request: Request) -> Response {
    asset_response(&context, request.uri().path().trim_start_matches('/'))
}

fn asset_response(context: &Context, name: &str) -> Response {
    match context.assets.get(name) {
        Some(asset) => {
            let mut response = Bytes::copy_from_slice(&asset.data).into_response();
            if let Ok(mime) = HeaderValue::from_str(&asset.mime) {
                response.headers_mut().insert(header::CONTENT_TYPE, mime);
            }
            response
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn info(State(context): State<Arc<Context>>) -> Json<Value> {
    let _identity = context.state.identity_switch_lock.lock_routine().await;
    let status = context
        .state
        .browser_access
        .status(context.state.browser_scope().as_ref());
    Json(
        json!({"protocol": WEB_PROTOCOL, "insecure_http": context.transport() == BrowserTransport::Http, "pairing_open": status.pairing_remaining_seconds > 0, "identity_ready": context.state.browser_scope().is_some()}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairRequest {
    label: String,
}

async fn request_pairing(
    State(context): State<Arc<Context>>,
    ConnectInfo(peer): ConnectInfo<Peer>,
    Json(request): Json<PairRequest>,
) -> Result<Response> {
    let _identity = context.state.identity_switch_lock.lock_routine().await;
    let scope = scope(&context)?;
    let ticket = context.state.browser_access.request_pairing(
        &scope,
        peer.0.ip(),
        &request.label,
        context.transport(),
    )?;
    let mut response =
        Json(json!({"request": ticket.request, "csrf": ticket.csrf.expose()})).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(&context, &ticket.cookie, true, false)?,
    );
    Ok(response)
}

async fn pending(State(context): State<Arc<Context>>, headers: HeaderMap) -> Result<Json<Value>> {
    let cookie = cookie(&context, &headers, true)?;
    let _identity = context.state.identity_switch_lock.lock_routine().await;
    let (request, approved, csrf) = context.state.browser_access.pending_status(
        &scope(&context)?,
        cookie.expose(),
        context.transport(),
    )?;
    Ok(Json(
        json!({"request": request, "approved": approved, "csrf": csrf.expose()}),
    ))
}

async fn exchange(State(context): State<Arc<Context>>, headers: HeaderMap) -> Result<Response> {
    let cookie = cookie(&context, &headers, true)?;
    let _identity = context.state.identity_switch_lock.lock_routine().await;
    let ticket = context.state.browser_access.exchange(
        &scope(&context)?,
        cookie.expose(),
        csrf(&headers)?,
        context.transport(),
    )?;
    let mut response = Json(json!({"ok": true})).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(&context, &ticket.cookie, false, false)?,
    );
    response.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(&context, &Secret::new(""), true, true)?,
    );
    Ok(response)
}

async fn session(State(context): State<Arc<Context>>, headers: HeaderMap) -> Result<Response> {
    let (permit, csrf) = authenticate(&context, &headers).await?;
    let (identity, remaining) = {
        let _identity = context.state.identity_switch_lock.lock_routine().await;
        let scope = scope(&context)?;
        let remaining = context
            .state
            .browser_access
            .remaining_seconds(&scope, &permit)?;
        (scope.identity, remaining)
    };
    let (epoch, igen, rgen) = context.bus.generations();
    private_response(
        context.clone(),
        permit,
        json!({
            "protocol": WEB_PROTOCOL, "api": ratspeak_api::API_VERSION.to_string(),
            "messenger_version": context.assets.version,
            "csrf": csrf.expose(), "epoch": epoch, "igen": igen, "rgen": rgen,
            "insecure_http": context.transport() == BrowserTransport::Http,
            "identity": {"active": identity, "locked": false},
            "commands": policy::COMMANDS.iter().chain(policy::PROJECTED_COMMANDS)
                .filter(|name| crate::registry::handler(name).is_some())
                .chain(PRESENTATION_COMMANDS).collect::<Vec<_>>(),
            "events": policy::EVENTS.iter().chain(policy::PROJECTED_EVENTS).collect::<Vec<_>>(),
            "session_idle_seconds": ratspeak_runtime::browser_access::SESSION_IDLE.as_secs(),
            "session_max_seconds": ratspeak_runtime::browser_access::SESSION_MAX_AGE.as_secs(),
            "idle_remaining_seconds": remaining.0,
            "absolute_remaining_seconds": remaining.1,
        }),
        "application/json",
    )
}

async fn logout(State(context): State<Arc<Context>>, headers: HeaderMap) -> Result<Response> {
    let permit = authorize(&context, &headers).await?;
    context.state.browser_access.logout(&permit);
    let mut response = Json(json!({"ok":true})).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(&context, &Secret::new(""), false, true)?,
    );
    Ok(response)
}

async fn activity(State(context): State<Arc<Context>>, headers: HeaderMap) -> Result<Json<Value>> {
    let permit = authorize(&context, &headers).await?;
    let _identity = context.state.identity_switch_lock.lock_routine().await;
    context
        .state
        .browser_access
        .activity(&scope(&context)?, &permit)?;
    let remaining = context
        .state
        .browser_access
        .remaining_seconds(&scope(&context)?, &permit)?;
    Ok(Json(
        json!({"idle_remaining_seconds": remaining.0, "absolute_remaining_seconds": remaining.1}),
    ))
}

async fn call(
    State(context): State<Arc<Context>>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(args): Json<Value>,
) -> Result<Response> {
    let permit = authorize(&context, &headers).await?;
    if PRESENTATION_COMMANDS.contains(&name.as_str()) {
        let target = if name == "api_channel_share" {
            let args: ratspeak_common::channel_share::ChannelShareArgs = serde_json::from_value(
                args.get("args").cloned().unwrap_or(Value::Null),
            )
            .map_err(|_| {
                WebError::new(
                    StatusCode::BAD_REQUEST,
                    "bad_request",
                    "The channel share arguments are invalid".into(),
                )
            })?;
            ratspeak_common::channel_share::build(&args.hub_destination_hash, args.room.as_deref())
        } else {
            ratspeak_common::channel_share::parse(
                args.get("payload")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        }
        .map_err(|error| WebError::new(StatusCode::BAD_REQUEST, "bad_request", error))?;
        return private_response(
            context,
            permit,
            serde_json::to_value(target).map_err(|_| {
                WebError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "The channel share could not be encoded".into(),
                )
            })?,
            "application/json",
        );
    }
    let reply = context
        .remote
        .call(permit.clone(), &name, args)
        .await
        .map_err(|error| {
            let status = match error.code.as_str() {
                "forbidden" => StatusCode::FORBIDDEN,
                "unauthorized" => StatusCode::UNAUTHORIZED,
                "busy" => StatusCode::TOO_MANY_REQUESTS,
                "not_found" => StatusCode::NOT_FOUND,
                "internal_error" | "database_error" | "database_unavailable" => {
                    StatusCode::SERVICE_UNAVAILABLE
                }
                _ => StatusCode::BAD_REQUEST,
            };
            let message = if status == StatusCode::SERVICE_UNAVAILABLE {
                "Ratspeak Core could not complete this request. Check it on the host computer."
                    .into()
            } else {
                error.message
            };
            WebError::new(status, error.code, message)
        })?;
    match reply {
        Reply::Json(value) => private_response(context, permit, value, "application/json"),
        Reply::Binary(bytes) => guarded_body(context, permit, bytes, "application/octet-stream"),
        Reply::Held(mut value, _) => {
            ratspeak_ipc::scrub(&mut value);
            Err(AccessError::Forbidden.into())
        }
    }
}

fn private_response(
    context: Arc<Context>,
    permit: BrowserPermit,
    mut value: Value,
    mime: &'static str,
) -> Result<Response> {
    let bytes = serde_json::to_vec(&value).map_err(|_| {
        WebError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "The browser reply could not be encoded".into(),
        )
    });
    ratspeak_ipc::scrub(&mut value);
    guarded_body(context, permit, bytes?, mime)
}

fn guarded_body(
    context: Arc<Context>,
    permit: BrowserPermit,
    bytes: Vec<u8>,
    mime: &'static str,
) -> Result<Response> {
    context
        .remote
        .check(&permit)
        .map_err(|_| WebError::from(AccessError::Unauthorized))?;
    let data = Zeroizing::new(bytes);
    let stream = futures_util::stream::unfold(
        (context, permit, data, 0usize, false),
        |(context, permit, data, offset, failed)| async move {
            if failed || offset >= data.len() {
                return None;
            }
            if !current(&context) || context.remote.check(&permit).is_err() {
                return Some((
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Browser session ended",
                    )),
                    (context, permit, data, offset, true),
                ));
            }
            let end = (offset + 16 * 1024).min(data.len());
            let bytes = Bytes::copy_from_slice(&data[offset..end]);
            Some((Ok(bytes), (context, permit, data, end, false)))
        },
    );
    Ok(([(header::CONTENT_TYPE, mime)], Body::from_stream(stream)).into_response())
}
