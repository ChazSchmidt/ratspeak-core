use std::net::Ipv6Addr;
use std::time::Duration;

use ratspeak_bridge::PhoneId;
use ratspeak_bridge::addr::device_address;
use ratspeak_bridge::limits::{LOGIN_CODE_TTL_SECS, SESSION_IDLE_SECS, SESSION_MAX_AGE_SECS};
use ratspeak_bridge::page::{
    Action, COOKIE, DeviceFacts, Failure, Handled, InterfaceFacts, InterfaceKind, InterfaceState,
    LoginCodeStore, MemoryLoginCodes, MemorySessions, Method, Notice, PageContext, PageServer,
    PathFacts, SessionStore, action_redirect, failure_response, login_url,
};
use ratspeak_bridge::wire::ErrorCode;

const PHONE: PhoneId = PhoneId([1; 16]);
const OTHER: PhoneId = PhoneId([2; 16]);

struct Device {
    address: Ipv6Addr,
    sessions: MemorySessions,
    codes: MemoryLoginCodes,
    facts: DeviceFacts,
    can_change: bool,
}

struct Reply {
    status: u16,
    head: String,
    body: String,
    raw: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(": ")?;
            key.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    fn cookie(&self) -> String {
        let set = self.header("Set-Cookie").expect("a cookie");
        set.split(';').next().unwrap().to_owned()
    }
}

impl Device {
    fn new() -> Self {
        Self {
            address: device_address(&[0x5c; 16]),
            sessions: MemorySessions::new(),
            codes: MemoryLoginCodes::new(),
            facts: DeviceFacts {
                name: "Studio Mac".into(),
                path: Some(PathFacts {
                    hops: Some(2),
                    interface: Some("TCP 203.0.113.9:4242".into()),
                    rtt: Some(Duration::from_millis(84)),
                }),
                uptime: Duration::from_secs(3 * 86_400 + 4 * 3600),
                interfaces: vec![
                    interface(
                        "0a01",
                        "RNS Testnet",
                        InterfaceKind::Internet,
                        InterfaceState::Up,
                    ),
                    interface(
                        "0a02",
                        "Backbone [2001:db8::42]:4242",
                        InterfaceKind::Server,
                        InterfaceState::Connecting,
                    ),
                    interface(
                        "0a03",
                        "<script>alert(1)</script>",
                        InterfaceKind::Radio,
                        InterfaceState::Paused,
                    ),
                ],
                version: "0.1.0".into(),
                last_announce: Some(Duration::from_secs(300)),
                local_network: Some(true),
                bluetooth_peer: Some(false),
                phone_kind: None,
            },
            can_change: false,
        }
    }

    fn handle(&mut self, phone: PhoneId, now: u64, request: &str) -> Handled {
        let mut ctx = PageContext {
            phone,
            address: self.address,
            now,
            sessions: &mut self.sessions,
            codes: &mut self.codes,
            facts: &self.facts,
            can_change: self.can_change,
        };
        PageServer::handle(request.as_bytes(), &mut ctx)
    }

    fn request(&mut self, phone: PhoneId, now: u64, head: &str) -> Reply {
        match self.handle(phone, now, head) {
            Handled::Response(bytes) => parse(&bytes),
            Handled::Action(action) => panic!("an action: {action:?}"),
        }
    }

    fn post(&mut self, phone: PhoneId, now: u64, extra: &str, body: &str) -> Handled {
        let request = format!(
            "POST /action HTTP/1.1\r\nHost: [{}]\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n{extra}\r\n{body}",
            self.address,
            body.len()
        );
        self.handle(phone, now, &request)
    }

    fn get(&mut self, phone: PhoneId, now: u64, target: &str, extra: &str) -> Reply {
        let head = format!(
            "GET {target} HTTP/1.1\r\nHost: [{}]\r\n{extra}\r\n",
            self.address
        );
        self.request(phone, now, &head)
    }

    fn login(&mut self, phone: PhoneId, now: u64) -> String {
        let code = self.codes.issue(phone, now);
        let url = login_url(&self.address, &code);
        let target = url.split_once(']').unwrap().1;
        let reply = self.get(phone, now, target, "");
        assert_eq!(reply.status, 303, "{}", reply.body);
        reply.cookie()
    }
}

fn interface(id: &str, name: &str, kind: InterfaceKind, state: InterfaceState) -> InterfaceFacts {
    InterfaceFacts {
        id: id.into(),
        name: name.into(),
        kind,
        state,
        rx: 1_240_000,
        tx: 34_000,
        phone_uses: false,
    }
}

/// The form token a page shows, from its hidden field.
fn form_token(body: &str) -> Option<String> {
    let at = body.find("name=\"t\" value=\"")? + "name=\"t\" value=\"".len();
    Some(body[at..].split('"').next()?.to_owned())
}

fn status_of(handled: Handled) -> u16 {
    match handled {
        Handled::Response(bytes) => parse(&bytes).status,
        Handled::Action(action) => panic!("an action: {action:?}"),
    }
}

fn parse(bytes: &[u8]) -> Reply {
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head[9..12].parse().unwrap();
    let reply = Reply {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
        raw: bytes.to_vec(),
    };
    for (name, value) in [
        (
            "Content-Security-Policy",
            "default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("X-Frame-Options", "DENY"),
        // Same-origin, so the page's own form POSTs carry its real Origin (no-referrer makes a
        // browser send `Origin: null`, which the origin check refuses).
        ("Referrer-Policy", "same-origin"),
        ("Connection", "close"),
    ] {
        assert_eq!(reply.header(name), Some(value), "{name} on {status}");
    }
    assert!(
        !head.to_ascii_lowercase().contains("access-control"),
        "never CORS"
    );
    let length: usize = reply.header("Content-Length").unwrap().parse().unwrap();
    assert!(
        body.is_empty() || body.len() == length,
        "Content-Length is the body's"
    );
    reply
}

#[test]
fn login_flow_sets_a_cookie_bound_to_the_phone() {
    let mut device = Device::new();
    let code = device.codes.issue(PHONE, 1000);
    let target = format!("/login?c={}", code.to_text());

    let reply = device.get(PHONE, 1001, &target, "");
    assert_eq!(reply.status, 303);
    assert_eq!(reply.header("Location"), Some("/"));
    let set = reply.header("Set-Cookie").unwrap();
    assert!(set.starts_with(&format!("{COOKIE}=")));
    assert!(set.ends_with("; HttpOnly; SameSite=Lax; Path=/; Max-Age=604800"));
    let cookie = reply.cookie();
    assert_eq!(cookie.len(), COOKIE.len() + 1 + 43);

    assert_eq!(
        device.get(PHONE, 1002, &target, "").status,
        401,
        "a code works once"
    );

    let page = device.get(
        PHONE,
        1003,
        "/",
        &format!("Cookie: theme=dark; {cookie}\r\n"),
    );
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Studio Mac"));
    assert!(page.body.contains("<span class=\"d\"></span>Online</p>"));
    assert!(
        !page.body.contains("Reached over the mesh"),
        "the status is just Online"
    );

    let stolen = device.get(OTHER, 1004, "/", &format!("Cookie: {cookie}\r\n"));
    assert_eq!(
        stolen.status, 401,
        "a cookie copied to another phone is useless"
    );
    assert!(stolen.body.contains("Open this page from Ratspeak Core"));
    assert!(!stolen.body.contains("Studio Mac"));

    let head = device.request(
        PHONE,
        1005,
        &format!(
            "HEAD / HTTP/1.1\r\nHost: [{}]:80\r\nCookie: {cookie}\r\n\r\n",
            device.address
        ),
    );
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(
        head.header("Content-Length"),
        Some(page.body.len().to_string().as_str())
    );
}

#[test]
fn login_refusals() {
    let mut device = Device::new();
    let code = device.codes.issue(PHONE, 1000);
    let target = format!("/login?c={}", code.to_text());
    assert_eq!(
        device.get(OTHER, 1001, &target, "").status,
        401,
        "another phone's code"
    );
    assert_eq!(
        device.get(PHONE, 1002, &target, "").status,
        401,
        "and it is used up"
    );

    let code = device.codes.issue(PHONE, 1000);
    let late = format!("/login?c={}", code.to_text());
    assert_eq!(
        device
            .get(PHONE, 1000 + LOGIN_CODE_TTL_SECS, &late, "")
            .status,
        401
    );

    for target in ["/login", "/login?c=", "/login?c=abc", "/login?x=1"] {
        assert_eq!(device.get(PHONE, 1000, target, "").status, 401, "{target}");
    }
    let code = device.codes.issue(PHONE, 1000);
    let extra = format!("/login?c={}&x=1", code.to_text());
    assert_eq!(device.get(PHONE, 1001, &extra, "").status, 401);
    let head = device.request(
        PHONE,
        1001,
        &format!(
            "HEAD /login?c=x HTTP/1.1\r\nHost: [{}]\r\n\r\n",
            device.address
        ),
    );
    assert_eq!((head.status, head.header("Allow")), (405, Some("GET")));
    assert!(device.sessions.records().is_empty());
}

#[test]
fn sessions_end_by_idle_age_and_removal() {
    let mut device = Device::new();
    let cookie = device.login(PHONE, 0);
    let header = format!("Cookie: {cookie}\r\n");
    assert_eq!(
        device
            .get(PHONE, SESSION_IDLE_SECS - 1, "/", &header)
            .status,
        200
    );
    assert_eq!(
        device
            .get(PHONE, 2 * SESSION_IDLE_SECS, "/", &header)
            .status,
        401,
        "idle"
    );

    let cookie = device.login(PHONE, 0);
    let header = format!("Cookie: {cookie}\r\n");
    let mut now = 0;
    while now + SESSION_IDLE_SECS / 2 < SESSION_MAX_AGE_SECS {
        now += SESSION_IDLE_SECS / 2;
        assert_eq!(device.get(PHONE, now, "/", &header).status, 200);
    }
    assert_eq!(
        device.get(PHONE, SESSION_MAX_AGE_SECS, "/", &header).status,
        401,
        "seven days"
    );

    let cookie = device.login(PHONE, 100);
    let other = device.login(OTHER, 100);
    device.sessions.revoke_phone(&PHONE);
    device.codes.revoke_phone(&PHONE);
    assert_eq!(
        device
            .get(PHONE, 101, "/", &format!("Cookie: {cookie}\r\n"))
            .status,
        401
    );
    assert_eq!(
        device
            .get(OTHER, 101, "/", &format!("Cookie: {other}\r\n"))
            .status,
        200
    );
}

#[test]
fn cookie_edge_cases() {
    let mut device = Device::new();
    let cookie = device.login(PHONE, 0);
    let value = cookie.split_once('=').unwrap().1;
    for (extra, status) in [
        (String::new(), 401),
        (format!("Cookie: {cookie}; {cookie}\r\n"), 401),
        (format!("Cookie: {cookie}\r\nCookie: {cookie}\r\n"), 401),
        (format!("Cookie: a=b\r\nCookie: {cookie}\r\n"), 200),
        (format!("Cookie: {COOKIE}={value}x\r\n"), 401),
        (format!("Cookie: other_{cookie}\r\n"), 401),
        ("Cookie: rs_bridge\r\n".to_owned(), 401),
    ] {
        assert_eq!(
            device.get(PHONE, 1, "/", &extra).status,
            status,
            "{extra:?}"
        );
    }
}

#[test]
fn host_and_origin_checks() {
    let mut device = Device::new();
    let cookie = device.login(PHONE, 0);
    let addr = device.address;
    let expanded = format!(
        "{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}",
        0xfdceu16, 0xb51eu16, 0x968fu16, 0x5c5cu16, 0x5c5cu16, 0x5c5cu16, 0x5c5cu16, 0x5c5cu16
    );
    for (host, status) in [
        (format!("[{addr}]"), 200),
        (format!("[{addr}]:80"), 200),
        (format!("[{}]", expanded.to_uppercase()), 200),
        (format!("[{addr}]:8080"), 421),
        (format!("{addr}"), 421),
        ("[fdce:b51e:968f::5]".to_owned(), 421),
        ("evil.example".to_owned(), 421),
        ("localhost".to_owned(), 421),
        (format!("[{addr}"), 421),
    ] {
        let head = format!("GET / HTTP/1.1\r\nHost: {host}\r\nCookie: {cookie}\r\n\r\n");
        assert_eq!(device.request(PHONE, 1, &head).status, status, "{host}");
    }
    let missing = format!("GET / HTTP/1.1\r\nCookie: {cookie}\r\n\r\n");
    assert_eq!(device.request(PHONE, 1, &missing).status, 421);

    for (origin, status) in [
        (format!("Origin: http://[{addr}]\r\n"), 200),
        (format!("Origin: http://[{addr}]:80\r\n"), 200),
        (format!("Origin: https://[{addr}]\r\n"), 403),
        ("Origin: null\r\n".to_owned(), 403),
        ("Origin: http://evil.example\r\n".to_owned(), 403),
        (
            format!("Origin: http://[{addr}]\r\nOrigin: http://[{addr}]\r\n"),
            403,
        ),
    ] {
        let extra = format!("{origin}Cookie: {cookie}\r\n");
        assert_eq!(
            device.get(PHONE, 1, "/", &extra).status,
            status,
            "{origin:?}"
        );
    }
}

#[test]
fn routes_and_methods() {
    let mut device = Device::new();
    let addr = device.address;
    assert_eq!(device.get(PHONE, 1, "/favicon.ico", "").status, 404);
    assert_eq!(device.get(PHONE, 1, "/?x=1", "").status, 401);
    let post = device.request(
        PHONE,
        1,
        &format!("PUT / HTTP/1.1\r\nHost: [{addr}]\r\n\r\n"),
    );
    assert_eq!(
        (post.status, post.header("Allow")),
        (405, Some("GET, HEAD"))
    );
    let body = device.request(
        PHONE,
        1,
        &format!("GET / HTTP/1.1\r\nHost: [{addr}]\r\nContent-Length: 3\r\n\r\nabc"),
    );
    assert_eq!(body.status, 413);
    assert_eq!(
        device
            .request(PHONE, 1, "GET / HTTP/1.1\r\nHost: x\r\n")
            .status,
        400,
        "incomplete"
    );
    assert_eq!(device.request(PHONE, 1, "garbage\r\n\r\n").status, 400);
    let long = format!(
        "GET / HTTP/1.1\r\nHost: [{addr}]\r\nX: {}\r\n\r\n",
        "a".repeat(9000)
    );
    assert_eq!(device.request(PHONE, 1, &long).status, 431);
}

#[test]
fn the_page_shows_facts_but_no_addresses_keys_or_hashes() {
    let mut device = Device::new();
    device.facts.name = "Mac 0123456789abcdef0123456789abcdef".into();
    let cookie = device.login(PHONE, 0);
    let page = device.get(PHONE, 1, "/", &format!("Cookie: {cookie}\r\n"));
    assert_eq!(page.status, 200);
    let body = &page.body;
    for shown in [
        "2 hops via TCP …",
        "84 ms",
        "3 days, 4 hours",
        "RNS Testnet",
        "Backbone …",
        "0.1.0",
        "Mac …",
    ] {
        assert!(body.contains(shown), "{shown} in {body}");
    }
    for hidden in [
        "203.0.113.9",
        "2001:db8",
        "0123456789abcdef",
        &device.address.to_string(),
        "fdce",
        "<script>",
    ] {
        assert!(!body.contains(hidden), "{hidden} leaked");
    }
    assert!(body.contains("&lt;script&gt;"));
    assert!(!body.contains("<script"), "no script at all");
    assert!(body.contains("prefers-color-scheme:dark"));
    assert!(
        !body.contains(&cookie[COOKIE.len() + 1..]),
        "the token is not echoed"
    );

    device.facts.path = Some(PathFacts {
        rtt: Some(Duration::from_millis(31)),
        ..PathFacts::default()
    });
    let page = device.get(PHONE, 2, "/", &format!("Cookie: {cookie}\r\n"));
    assert!(page.body.contains("A Reticulum Link") && page.body.contains("31 ms"));

    device.facts.path = None;
    device.facts.interfaces.clear();
    let page = device.get(PHONE, 2, "/", &format!("Cookie: {cookie}\r\n"));
    assert!(page.body.contains("Unknown") && page.body.contains("No interfaces<"));
}

fn packed_len(raw: &[u8]) -> usize {
    use ratspeak_bridge::wire::PageReply;
    let packed = PageReply::packed(raw.to_vec());
    let rmpv::Value::Map(fields) = &packed else {
        panic!("packed: {packed:?}")
    };
    let rmpv::Value::Binary(z) = &fields[0].1 else {
        panic!()
    };
    let len = z.len();
    assert_eq!(
        PageReply::from_value(packed).unwrap(),
        PageReply::Http(raw.to_vec())
    );
    len
}

#[test]
fn the_page_is_small_and_crosses_the_mesh_packed() {
    use ratspeak_bridge::wire::PageReply;
    let mut device = Device::new();
    let cookie = device.login(PHONE, 1);
    let page = device.get(PHONE, 2, "/", &format!("Cookie: {cookie}\r\n"));
    assert_eq!(page.status, 200);
    let packed = packed_len(&page.raw);
    println!("read-only page: {} bytes, {packed} packed", page.raw.len());
    assert!(
        page.raw.len() <= 4608,
        "read-only: {} bytes",
        page.raw.len()
    );
    assert!(packed <= 1792, "read-only packed to {packed} bytes");

    // Six interfaces with every button, the longest notice, and long names: 6 KiB, 2 KiB packed.
    device.can_change = true;
    device.facts.interfaces = (0..6)
        .map(|i| {
            let mut facts = interface(
                &format!("{i:012x}"),
                &format!("Ratspeak Diamond relay number {i}"),
                [
                    InterfaceKind::Internet,
                    InterfaceKind::Server,
                    InterfaceKind::Radio,
                ][i % 3],
                InterfaceState::Up,
            );
            facts.rx = 123_456_789_012;
            facts.tx = 98_765_432_101;
            facts
        })
        .collect();
    device.facts.bluetooth_peer = Some(true);
    let page = device.get(PHONE, 3, "/?n=tm", &format!("Cookie: {cookie}\r\n"));
    assert_eq!(page.status, 200);
    assert_eq!(page.body.matches("<button").count(), 6 * 2 + 4);
    let packed = packed_len(&page.raw);
    println!(
        "page at six interfaces: {} bytes, {packed} packed",
        page.raw.len()
    );
    assert!(page.raw.len() <= 6 * 1024, "{} bytes", page.raw.len());
    assert!(packed <= 2 * 1024, "packed to {packed} bytes");

    // A short reply crosses as it is.
    let small = b"HTTP/1.1 404 Not Found\r\n\r\n".to_vec();
    assert_eq!(PageReply::packed(small.clone()), rmpv::Value::Binary(small));
}

#[test]
fn without_can_change_settings_the_page_has_no_buttons_and_posts_get_403() {
    let mut device = Device::new();
    let cookie = device.login(PHONE, 1);
    let page = device.get(PHONE, 2, "/", &format!("Cookie: {cookie}\r\n"));
    assert!(page.body.contains(
        "Changes are off for this iPhone. Turn on Can change settings for it on this computer."
    ));
    for absent in ["<form", "<button", "name=\"t\"", ">Restart<"] {
        assert!(!page.body.contains(absent), "{absent}");
    }
    assert!(page.body.contains("Local Network") && page.body.contains(">On<"));
    // Turned on, the same session gets its form; turned off again, a post with it is refused.
    device.can_change = true;
    let page = device.get(PHONE, 3, "/", &format!("Cookie: {cookie}\r\n"));
    let token = form_token(&page.body).expect("a form");
    device.can_change = false;
    let refused = device.post(
        PHONE,
        4,
        &format!("Cookie: {cookie}\r\n"),
        &format!("t={token}&a=announce"),
    );
    let Handled::Response(bytes) = refused else {
        panic!("refused")
    };
    let reply = parse(&bytes);
    assert_eq!(reply.status, 403);
    assert!(reply.body.contains("Changes are off"));
}

#[test]
fn a_post_needs_this_sessions_token_from_this_page() {
    let mut device = Device::new();
    device.can_change = true;
    let cookie = device.login(PHONE, 1);
    let other_cookie = device.login(PHONE, 1);
    let stranger = device.login(OTHER, 1);
    let with = |cookie: &str| format!("Cookie: {cookie}\r\n");
    let page = device.get(PHONE, 2, "/", &with(&cookie));
    let token = form_token(&page.body).unwrap();
    let other_token = form_token(&device.get(PHONE, 2, "/", &with(&other_cookie)).body).unwrap();
    assert_ne!(token, other_token, "each session has its own");
    let addr = device.address;
    let own = format!("Origin: http://[{addr}]\r\n");
    let body = format!("t={token}&a=pause.0a01");

    assert_eq!(
        device.post(
            PHONE,
            3,
            &format!("{own}{}Sec-Fetch-Site: same-origin\r\n", with(&cookie)),
            &body
        ),
        Handled::Action(Action::Pause("0a01".into()))
    );
    for extra in [
        with(&cookie),
        format!("Sec-Fetch-Site: none\r\n{}", with(&cookie)),
    ] {
        assert!(
            matches!(device.post(PHONE, 3, &extra, &body), Handled::Action(_)),
            "{extra}"
        );
    }
    let cases: Vec<(String, String, u16)> = vec![
        (with(&cookie), "a=pause.0a01".into(), 400),
        (with(&cookie), format!("t={token}"), 400),
        (with(&cookie), format!("t={token}&a=shutdown"), 400),
        (with(&cookie), format!("t={token}A&a=announce"), 403),
        (
            with(&cookie),
            "t=AAAAAAAAAAAAAAAAAAAAAA&a=announce".into(),
            403,
        ),
        (with(&cookie), format!("t={other_token}&a=announce"), 403),
        (with(&other_cookie), body.clone(), 403),
        (String::new(), body.clone(), 401),
        (with(&stranger), body.clone(), 401),
        (
            format!("Origin: http://evil.example\r\n{}", with(&cookie)),
            body.clone(),
            403,
        ),
        (
            format!("Origin: null\r\n{}", with(&cookie)),
            body.clone(),
            403,
        ),
        (
            format!("Sec-Fetch-Site: cross-site\r\n{}", with(&cookie)),
            body.clone(),
            403,
        ),
        (
            format!("Sec-Fetch-Site: same-site\r\n{}", with(&cookie)),
            body.clone(),
            403,
        ),
    ];
    for (extra, body, status) in cases {
        assert_eq!(
            status_of(device.post(PHONE, 3, &extra, &body)),
            status,
            "{extra} {body}"
        );
    }
    // A body cut short, the wrong media type, a form over 1 KiB.
    let cut = format!(
        "POST /action HTTP/1.1\r\nHost: [{addr}]\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 40\r\n{}\r\nt=",
        with(&cookie)
    );
    assert_eq!(status_of(device.handle(PHONE, 3, &cut)), 400);
    let plain = format!(
        "POST /action HTTP/1.1\r\nHost: [{addr}]\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n{}\r\n{body}",
        body.len(),
        with(&cookie)
    );
    assert_eq!(status_of(device.handle(PHONE, 3, &plain)), 415);
    let big = format!("{body}&{}", "x".repeat(1100));
    assert_eq!(status_of(device.post(PHONE, 3, &with(&cookie), &big)), 413);
    // Methods.
    let get = device.get(PHONE, 3, "/action", &with(&cookie));
    assert_eq!((get.status, get.header("Allow")), (405, Some("POST")));
    let post_root = device.handle(
        PHONE,
        3,
        &format!("POST / HTTP/1.1\r\nHost: [{addr}]\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 0\r\n\r\n"),
    );
    assert_eq!(status_of(post_root), 405);
}

#[test]
fn after_an_action_the_page_shows_its_notice() {
    let reply = parse(&action_redirect(Notice::Paused));
    assert_eq!(reply.status, 303);
    assert_eq!(reply.header("Location"), Some("/?n=pa"));
    assert!(reply.body.is_empty());
    let mut device = Device::new();
    let cookie = device.login(PHONE, 1);
    let cookie = format!("Cookie: {cookie}\r\n");
    let page = device.get(PHONE, 2, "/?n=own", &cookie);
    assert!(page.body.contains(
        "<p class=\"n w\" role=\"status\">This is the connection your iPhone uses to reach this page.</p>"
    ));
    let page = device.get(PHONE, 2, "/?n=an", &cookie);
    assert!(
        page.body
            .contains("<p class=\"n\" role=\"status\">Announced.</p>")
    );
    let page = device.get(PHONE, 2, "/?n=%3Cscript%3E", &cookie);
    assert!(!page.body.contains("role=\"status\""));
    assert_eq!(device.get(PHONE, 2, "/?n=an", "").status, 401);
}

#[test]
fn buttons_follow_each_interfaces_state_and_spare_the_phones_connection() {
    let mut device = Device::new();
    device.can_change = true;
    let cookie = format!("Cookie: {}\r\n", device.login(PHONE, 1));
    let page = |device: &mut Device| device.get(PHONE, 2, "/", &cookie).body;
    let mut off = interface(
        "0a04",
        "Old hub",
        InterfaceKind::Internet,
        InterfaceState::Off,
    );
    off.rx = 0;
    device.facts.interfaces.push(off);
    device.facts.interfaces.push(interface(
        "0a05",
        "Local",
        InterfaceKind::LocalNetwork,
        InterfaceState::Up,
    ));
    let body = page(&mut device);
    for shown in [
        "value=\"pause.0a01\">Pause<",
        "value=\"reconnect.0a01\">Reconnect<",
        "value=\"pause.0a02\"",
        "value=\"resume.0a03\">Resume<",
        "value=\"local.off\">Turn off<",
        "value=\"bluetooth.on\">Turn on<",
        // The whole-device actions come first, one tap each.
        "<div class=\"a\"><button name=\"a\" value=\"announce\">Announce</button><button name=\"a\" value=\"restart\">Restart</button></div><section><h2>Connection",
        // Sent before received, as Ratspeak Core shows traffic.
        "Internet · Connected · ↑34 KB ↓1.2 MB",
        "Radio · Paused",
        "Internet · Off · ↑34 KB ↓0 B",
        "Last announce</dt><dd>5 min ago",
        "<form method=\"post\" action=\"/action\">",
    ] {
        assert!(body.contains(shown), "{shown} in {body}");
    }
    for hidden in ["resume.0a01", "pause.0a03", ".0a04", ".0a05", "2001:db8"] {
        assert!(!body.contains(hidden), "{hidden}");
    }

    // The phone's Link came in on an interface, or on Local Network: no button touches it.
    device.facts.interfaces[0].phone_uses = true;
    device.facts.phone_kind = Some(InterfaceKind::LocalNetwork);
    device.facts.bluetooth_peer = None;
    let body = page(&mut device);
    // No label: the phone's own connection simply has no buttons.
    assert!(body.contains("Internet · Connected · ↑34 KB ↓1.2 MB</small></span></li>"));
    assert!(body.contains("Local Network</dt><dd>On</dd>"));
    assert!(!body.contains("Your iPhone"));
    for hidden in [
        "pause.0a01",
        "reconnect.0a01",
        "local.off",
        "Bluetooth Peer",
    ] {
        assert!(!body.contains(hidden), "{hidden}");
    }
    assert!(body.contains("pause.0a02"), "the others keep theirs");
    device.facts.local_network = Some(false);
    assert!(
        page(&mut device).contains("value=\"local.on\""),
        "an off switch can come on"
    );
}

#[test]
fn a_packed_reply_cannot_unpack_past_the_limit() {
    use ratspeak_bridge::limits::MAX_RESPONSE;
    use ratspeak_bridge::wire::{PageReply, WireError};
    let mut bomb = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    bomb.resize(MAX_RESPONSE * 4, b'a');
    let z = miniz_oxide::deflate::compress_to_vec(&bomb, 9);
    assert!(z.len() < 16 * 1024);
    let value = rmpv::Value::Map(vec![(rmpv::Value::from("z"), rmpv::Value::Binary(z))]);
    assert_eq!(PageReply::from_value(value), Err(WireError::Size));
}

#[test]
fn failure_pages_for_the_phone() {
    for (failure, status) in [
        (Failure::Refused(ErrorCode::Unpaired), 403),
        (Failure::Refused(ErrorCode::Closed), 503),
        (Failure::Refused(ErrorCode::Busy), 503),
        (Failure::Refused(ErrorCode::Version), 502),
        (Failure::Refused(ErrorCode::Unknown), 502),
        (Failure::BadReply, 502),
        (Failure::Unreachable, 504),
        (Failure::Timeout, 504),
        (Failure::Radio, 502),
    ] {
        let reply = parse(&failure_response(failure, Method::Get));
        assert_eq!(reply.status, status, "{failure:?}");
        assert!(!reply.body.is_empty());
        let head = parse(&failure_response(failure, Method::Head));
        assert!(head.body.is_empty());
    }
}

#[test]
fn arbitrary_heads_never_panic() {
    let mut device = Device::new();
    let cookie = device.login(PHONE, 0);
    let base = format!(
        "GET /login?c=aaaa HTTP/1.1\r\nHost: [{}]\r\nOrigin: http://[{}]\r\nCookie: {cookie}\r\n\r\n",
        device.address, device.address
    );
    let mut seed = 0xdead_beef_cafe_f00du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..5_000 {
        let mut bytes = base.clone().into_bytes();
        for _ in 0..(next() % 5 + 1) {
            let at = (next() as usize) % bytes.len();
            bytes[at] = next() as u8;
        }
        let mut ctx = PageContext {
            phone: PHONE,
            address: device.address,
            now: 1,
            sessions: &mut device.sessions,
            codes: &mut device.codes,
            facts: &device.facts,
            can_change: true,
        };
        if let Handled::Response(reply) = PageServer::handle(&bytes, &mut ctx) {
            assert!(reply.starts_with(b"HTTP/1.1 "));
        }
    }
}
