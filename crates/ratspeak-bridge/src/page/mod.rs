//! The computer's device page, served from `/page` requests.
//!
//! [`PageServer::handle`] takes one request head and returns the whole response. Routes:
//!
//! - `GET /login?c=<code>`: a [`LoginCode`] issued to this phone becomes a session cookie
//!   ([`COOKIE`]) and a 303 to `/`, so the code leaves the address bar;
//! - `GET|HEAD /`: the page, for a session of this phone; otherwise a 401 page that says to
//!   open it from Ratspeak Core. `?n=<code>` adds an action's [`Notice`];
//! - `POST /action`: a page [`Form`] from this phone's session, its token the session's own,
//!   from a phone that may change settings: [`Handled::Action`] for the host to carry out and
//!   answer with [`action_redirect`];
//! - anything else is 404, a method the route does not take 405, a `Host` other than the
//!   device's own address 421, and an `Origin` other than its own, or a POST from another site,
//!   403.
//!
//! Every response carries a strict CSP, `no-store` and `Connection: close`, and never CORS
//! headers. The page shows [`DeviceFacts`] and never keys, IP addresses or identity hashes.

mod action;
mod html;
mod http;
mod session;

use std::net::Ipv6Addr;
use std::time::Duration;

pub use action::{Action, ActionLimits, Form, Notice};
pub use http::{FORM_CONTENT_TYPE, Method, ParseError, Request, parse_request};
pub use session::{
    FormToken, LoginCode, LoginCodeStore, MemoryLoginCodes, MemorySessions, SessionRecord,
    SessionStore, SessionToken,
};

use crate::PhoneId;
use crate::limits::SESSION_MAX_AGE_SECS;
use crate::wire::ErrorCode;

/// The session cookie's name.
pub const COOKIE: &str = "rs_bridge";

/// What the page shows, filled by the host for each request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceFacts {
    /// The computer's name.
    pub name: String,
    /// The path the phone's Link takes, as the computer sees it.
    pub path: Option<PathFacts>,
    pub uptime: Duration,
    /// Every interface, in the computer's order.
    pub interfaces: Vec<InterfaceFacts>,
    /// Ratspeak Core's version.
    pub version: String,
    /// How long ago this computer last announced.
    pub last_announce: Option<Duration>,
    /// Local Network (AutoInterface): `Some(on)` where the computer offers it.
    pub local_network: Option<bool>,
    /// Bluetooth Peer: `Some(on)` where the computer offers it.
    pub bluetooth_peer: Option<bool>,
    /// Which of [`Self::local_network`] and [`Self::bluetooth_peer`] carries the phone's Link,
    /// so the page offers no switch that would cut it.
    pub phone_kind: Option<InterfaceKind>,
}

/// One interface as the page shows it: never its address or settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceFacts {
    /// The computer's id for it, which forms name it by; stale once the interface changes.
    pub id: String,
    pub name: String,
    pub kind: InterfaceKind,
    pub state: InterfaceState,
    /// Bytes received and sent.
    pub rx: u64,
    pub tx: u64,
    /// The phone's Link arrived on it, so nothing on the page may pause it.
    pub phone_uses: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceKind {
    Internet,
    Server,
    LocalNetwork,
    Bluetooth,
    Radio,
    Other,
}

impl InterfaceKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Internet => "Internet",
            Self::Server => "Server",
            Self::LocalNetwork => "Local Network",
            Self::Bluetooth => "Bluetooth",
            Self::Radio => "Radio",
            Self::Other => "Connection",
        }
    }

    /// Whether the page pauses, resumes and reconnects it one by one; Local Network and
    /// Bluetooth Peer have their own switches.
    pub fn per_interface(self) -> bool {
        matches!(self, Self::Internet | Self::Server | Self::Radio)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceState {
    Up,
    Connecting,
    Paused,
    Off,
}

impl InterfaceState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Up => "Connected",
            Self::Connecting => "Connecting",
            Self::Paused => "Paused",
            Self::Off => "Off",
        }
    }
}

/// What the computer knows of the path; any part may be unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathFacts {
    pub hops: Option<u8>,
    /// Name of the first interface on the path.
    pub interface: Option<String>,
    pub rtt: Option<Duration>,
}

/// One request's surroundings.
pub struct PageContext<'a> {
    /// The phone whose Link carries the request.
    pub phone: PhoneId,
    /// This device's bridge address; `Host` must name it.
    pub address: Ipv6Addr,
    /// Wall clock, Unix seconds.
    pub now: u64,
    pub sessions: &'a mut dyn SessionStore,
    pub codes: &'a mut dyn LoginCodeStore,
    pub facts: &'a DeviceFacts,
    /// The phone may change settings ("Can change settings", off by default).
    pub can_change: bool,
}

/// What a request comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handled {
    /// The whole HTTP response.
    Response(Vec<u8>),
    /// A checked page action: carry it out (or refuse it), then answer [`action_redirect`].
    Action(Action),
}

impl Handled {
    /// The response, for callers that never take actions.
    pub fn into_response(self) -> Option<Vec<u8>> {
        match self {
            Self::Response(bytes) => Some(bytes),
            Self::Action(_) => None,
        }
    }
}

/// The device page.
pub struct PageServer;

impl PageServer {
    /// What one request (its head, and a form's body after it) comes to.
    pub fn handle(bytes: &[u8], ctx: &mut PageContext<'_>) -> Handled {
        Self::route(bytes, ctx).map_or_else(Handled::Action, Handled::Response)
    }

    fn route(bytes: &[u8], ctx: &mut PageContext<'_>) -> Result<Vec<u8>, Action> {
        let request = match parse_request(bytes) {
            Ok(request) => request,
            Err(ParseError::Incomplete) => return Ok(status_page(400, false)),
            Err(error) => return Ok(status_page(error.status().unwrap_or(400), false)),
        };
        let head_only = request.method == Method::Head;
        if !request
            .host
            .is_some_and(|host| names_address(host, &ctx.address))
        {
            return Ok(status_page(421, head_only));
        }
        if request.origins.len() > 1
            || request
                .origins
                .first()
                .is_some_and(|origin| !is_own_origin(origin, &ctx.address))
        {
            return Ok(status_page(403, head_only));
        }
        let (path, query) = request
            .target
            .split_once('?')
            .unwrap_or((request.target, ""));
        Ok(match (path, request.method) {
            ("/", Method::Get | Method::Head) => match session_form(&request, ctx) {
                Some(form) => {
                    let notice = query.strip_prefix("n=").and_then(Notice::from_code);
                    let page = html::device(ctx.facts, ctx.can_change.then_some(&form), notice);
                    http::response(200, &[], &page, head_only)
                }
                None => status_page(401, head_only),
            },
            ("/login", Method::Get) => login(query, ctx),
            ("/login", _) => allow(&["GET"]),
            ("/action", Method::Post) => return action(&request, bytes, ctx),
            ("/action", _) => allow(&["POST"]),
            ("/", Method::Post) => allow(&["GET", "HEAD"]),
            _ => status_page(404, head_only),
        })
    }
}

fn allow(methods: &[&str]) -> Vec<u8> {
    http::response(
        405,
        &[("Allow", &methods.join(", "))],
        &status_body(405),
        false,
    )
}

/// `POST /action`: the session's own form, from a phone that may change settings.
fn action(
    request: &Request<'_>,
    bytes: &[u8],
    ctx: &mut PageContext<'_>,
) -> Result<Vec<u8>, Action> {
    // `Origin` was checked already; a browser that names another site is refused too.
    if request
        .fetch_site
        .is_some_and(|site| !matches!(site, "same-origin" | "none"))
    {
        return Ok(status_page(403, false));
    }
    let Some(token) = session_form(request, ctx) else {
        return Ok(status_page(401, false));
    };
    if !ctx.can_change {
        return Ok(http::response(
            403,
            &[],
            &html::message("Changes are off", html::CHANGES_OFF),
            false,
        ));
    }
    let Some(form) = request.body(bytes).and_then(Form::parse) else {
        return Ok(status_page(400, false));
    };
    if !token.matches(&form.token) {
        return Ok(status_page(403, false));
    }
    Err(form.action)
}

/// The answer to a page action, sent before anything it starts: back to the page, with its
/// notice.
pub fn action_redirect(notice: Notice) -> Vec<u8> {
    let location = format!("/?n={}", notice.code());
    http::response(303, &[("Location", &location)], "", false)
}

fn login(query: &str, ctx: &mut PageContext<'_>) -> Vec<u8> {
    let code = query
        .strip_prefix("c=")
        .filter(|code| !code.contains('&'))
        .and_then(LoginCode::parse);
    match code {
        Some(code) if ctx.codes.redeem(&code, &ctx.phone, ctx.now) => {
            let token = ctx.sessions.create(ctx.phone, ctx.now);
            // Lax, not Strict: Open page starts in Ratspeak Core, so the browser counts this
            // redirect as cross-site and would drop a Strict cookie on the way to `/`.
            let cookie = format!(
                "{COOKIE}={}; HttpOnly; SameSite=Lax; Path=/; Max-Age={SESSION_MAX_AGE_SECS}",
                token.to_cookie_value()
            );
            http::response(
                303,
                &[("Location", "/"), ("Set-Cookie", &cookie)],
                // A browser never shows a redirect's body, so none crosses the mesh.
                "",
                false,
            )
        }
        _ => status_page(401, false),
    }
}

/// The form token of the request's session, when it carries one live session of this phone.
fn session_form(request: &Request<'_>, ctx: &mut PageContext<'_>) -> Option<FormToken> {
    let mut found = None;
    for header in &request.cookies {
        for pair in header.split(';') {
            let Some((name, value)) = pair.trim().split_once('=') else {
                continue;
            };
            if name == COOKIE {
                if found.is_some() {
                    return None;
                }
                found = Some(value);
            }
        }
    }
    let token = SessionToken::from_cookie_value(found?)?;
    ctx.sessions.check(&token, &ctx.phone, ctx.now)
}

/// `[addr]` or `[addr]:80`, in any spelling of the address.
fn names_address(authority: &str, address: &Ipv6Addr) -> bool {
    let Some(rest) = authority.strip_prefix('[') else {
        return false;
    };
    let Some((host, port)) = rest.split_once(']') else {
        return false;
    };
    matches!(port, "" | ":80") && host.parse::<Ipv6Addr>().is_ok_and(|host| host == *address)
}

fn is_own_origin(origin: &str, address: &Ipv6Addr) -> bool {
    origin
        .strip_prefix("http://")
        .is_some_and(|authority| names_address(authority, address))
}

fn status_body(status: u16) -> String {
    let (title, line) = match status {
        401 => (
            "Open this page from Ratspeak Core",
            "On your iPhone, open Ratspeak Core, then this device, then Open page.",
        ),
        403 => ("Not allowed", "This page only opens from its own address."),
        404 => ("Not found", "This device has no such page."),
        405 => ("Not allowed", "This page doesn’t take that request."),
        413 => ("Too large", "This page takes no uploads."),
        415 => ("Not allowed", "This page only takes its own buttons."),
        421 => ("Wrong address", "Open this page from Ratspeak Core."),
        431 => ("Too large", "The request was too large."),
        _ => ("Bad request", "The request could not be read."),
    };
    html::message(title, line)
}

/// What the phone sends for `request` (parsed from `bytes`): the request line, only the headers
/// the computer reads (`Host`, `Origin`, `Cookie`, and for a form `Content-Type`,
/// `Content-Length` and `Sec-Fetch-Site`) and a form's body, so the rest of what a browser sends
/// never crosses the mesh. `None` until all of a form's body is in `bytes`.
pub fn minimal_request(request: &Request<'_>, bytes: &[u8]) -> Option<Vec<u8>> {
    let body = request.body(bytes)?;
    let mut out = minimal_head(request);
    out.extend_from_slice(body);
    Some(out)
}

fn minimal_head(request: &Request<'_>) -> Vec<u8> {
    let method = match request.method {
        Method::Get => "GET",
        Method::Head => "HEAD",
        Method::Post => "POST",
    };
    let mut head = format!("{method} {} HTTP/1.1\r\n", request.target);
    if let Some(host) = request.host {
        head.push_str(&format!("Host: {host}\r\n"));
    }
    for origin in &request.origins {
        head.push_str(&format!("Origin: {origin}\r\n"));
    }
    if !request.cookies.is_empty() {
        head.push_str(&format!("Cookie: {}\r\n", request.cookies.join("; ")));
    }
    if request.method == Method::Post {
        if let Some(kind) = request.content_type {
            head.push_str(&format!("Content-Type: {kind}\r\n"));
        }
        head.push_str(&format!("Content-Length: {}\r\n", request.content_length));
        if let Some(site) = request.fetch_site {
            head.push_str(&format!("Sec-Fetch-Site: {site}\r\n"));
        }
    }
    head.push_str("\r\n");
    head.into_bytes()
}

/// Whether `target` is a browser asking for a site icon, which the device page never has: the
/// phone answers it itself.
pub fn is_icon_request(target: &str) -> bool {
    let path = target.split(['?', '#']).next().unwrap_or(target);
    path == "/favicon.ico" || path.starts_with("/apple-touch-icon")
}

/// A local error response, for heads the phone refuses itself.
#[cfg_attr(not(feature = "phone"), allow(dead_code))]
pub(crate) fn status_response(status: u16) -> Vec<u8> {
    status_page(status, false)
}

fn status_page(status: u16, head_only: bool) -> Vec<u8> {
    let extra: &[(&str, &str)] = if status == 405 {
        &[("Allow", "GET, HEAD")]
    } else {
        &[]
    };
    http::response(status, extra, &status_body(status), head_only)
}

/// Why the phone could not fetch a page, for [`failure_response`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The computer refused the request.
    Refused(ErrorCode),
    /// No path, or the Link could not be opened.
    Unreachable,
    /// No reply within the budget.
    Timeout,
    /// The only path crosses a radio link, which pages never use.
    Radio,
    /// The reply was malformed or too large.
    BadReply,
}

/// The response the phone gives Safari when the computer's own cannot be had.
pub fn failure_response(failure: Failure, method: Method) -> Vec<u8> {
    let (status, title, line) = match failure {
        Failure::Refused(ErrorCode::Unpaired) => (
            403,
            "This iPhone isn’t paired",
            "Pair it again from this computer’s Ratspeak Core.",
        ),
        Failure::Refused(ErrorCode::Closed) => (
            503,
            "This page isn’t shared",
            "Turn on Share this device’s page in Ratspeak Core on the computer.",
        ),
        Failure::Refused(ErrorCode::Busy | ErrorCode::Full) => {
            (503, "This device is busy", "Try again in a moment.")
        }
        Failure::Refused(ErrorCode::Version) => (
            502,
            "Update Ratspeak Core",
            "This iPhone and the computer run versions that can’t talk to each other.",
        ),
        Failure::Refused(_) | Failure::BadReply => (
            502,
            "Something went wrong",
            "The computer’s reply could not be shown.",
        ),
        Failure::Unreachable => (
            504,
            "This device can’t be reached",
            "Check that it’s on and connected to the mesh.",
        ),
        Failure::Timeout => (
            504,
            "This device didn’t answer in time",
            "Try again in a moment.",
        ),
        Failure::Radio => (
            502,
            "Only reachable over radio",
            "Device pages never use radio links. Connect both over the internet or Wi-Fi.",
        ),
    };
    http::response(
        status,
        &[],
        &html::message(title, line),
        method == Method::Head,
    )
}

/// `http://[address]/login?c=<code>`, the address Ratspeak Core opens in Safari.
pub fn login_url(address: &Ipv6Addr, code: &LoginCode) -> String {
    format!("http://[{address}]/login?c={}", code.to_text())
}
