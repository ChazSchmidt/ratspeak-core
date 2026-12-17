//! The phone stack against a real TCP client: a second smoltcp interface playing Safari.
#![cfg(feature = "phone")]

use std::collections::VecDeque;
use std::net::Ipv6Addr;
use std::time::{Duration, Instant};

use ratspeak_bridge::addr::{PHONE_ADDR, PREFIX_LEN, device_address};
use ratspeak_bridge::limits::{CONNECTION_BUDGET, MAX_CONNECTIONS, MAX_RESPONSE, MEMORY_BUDGET};
use ratspeak_bridge::page::Method;
use ratspeak_bridge::phone::{ConnId, Event, PhoneStack};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant as StackInstant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr};

#[derive(Default)]
struct Pipe {
    inbound: VecDeque<Vec<u8>>,
    outbound: VecDeque<Vec<u8>>,
}

struct Rx(Vec<u8>);
impl RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

struct Tx<'a>(&'a mut VecDeque<Vec<u8>>);
impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut packet = vec![0; len];
        let result = f(&mut packet);
        self.0.push_back(packet);
        result
    }
}

impl Device for Pipe {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: StackInstant) -> Option<(Rx, Tx<'_>)> {
        let packet = self.inbound.pop_front()?;
        Some((Rx(packet), Tx(&mut self.outbound)))
    }
    fn transmit(&mut self, _: StackInstant) -> Option<Tx<'_>> {
        Some(Tx(&mut self.outbound))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = 1280;
        caps
    }
}

/// Safari: TCP clients at the phone's address.
struct Safari {
    epoch: Instant,
    iface: Interface,
    sockets: SocketSet<'static>,
    pipe: Pipe,
    next_port: u16,
}

impl Safari {
    fn new(epoch: Instant) -> Self {
        let mut pipe = Pipe::default();
        let mut iface = Interface::new(
            Config::new(HardwareAddress::Ip),
            &mut pipe,
            StackInstant::ZERO,
        );
        iface.update_ip_addrs(|addrs| {
            addrs
                .push(IpCidr::new(IpAddress::Ipv6(PHONE_ADDR), PREFIX_LEN))
                .unwrap();
        });
        Self {
            epoch,
            iface,
            sockets: SocketSet::new(Vec::new()),
            pipe,
            next_port: 49_152,
        }
    }

    fn connect(&mut self, to: Ipv6Addr, port: u16) -> SocketHandle {
        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; 64 * 1024]),
            tcp::SocketBuffer::new(vec![0; 16 * 1024]),
        );
        self.next_port += 1;
        socket
            .connect(
                self.iface.context(),
                (IpAddress::Ipv6(to), port),
                self.next_port,
            )
            .unwrap();
        self.sockets.add(socket)
    }

    fn socket(&mut self, handle: SocketHandle) -> &mut tcp::Socket<'static> {
        self.sockets.get_mut::<tcp::Socket>(handle)
    }

    fn stamp(&self, now: Instant) -> StackInstant {
        StackInstant::from_micros((now - self.epoch).as_micros() as i64)
    }
}

struct World {
    now: Instant,
    stack: PhoneStack,
    safari: Safari,
    events: Vec<Event>,
    received: std::collections::HashMap<SocketHandle, Vec<u8>>,
    peak_bytes: usize,
}

impl World {
    fn new() -> Self {
        let now = Instant::now();
        let mut stack = PhoneStack::new(now);
        stack.set_devices(&[device()]);
        Self {
            now,
            stack,
            safari: Safari::new(now),
            events: Vec::new(),
            received: Default::default(),
            peak_bytes: 0,
        }
    }

    /// Runs both sides for `rounds` steps of 5 ms.
    fn run(&mut self, rounds: usize) {
        for _ in 0..rounds {
            self.now += Duration::from_millis(5);
            let stamp = self.safari.stamp(self.now);
            self.safari
                .iface
                .poll(stamp, &mut self.safari.pipe, &mut self.safari.sockets);
            while let Some(packet) = self.safari.pipe.outbound.pop_front() {
                self.stack.input(&packet, self.now);
            }
            self.events.extend(self.stack.poll(self.now));
            self.peak_bytes = self.peak_bytes.max(self.stack.held_bytes());
            while let Some(packet) = self.stack.output() {
                assert!(packet.len() <= 1280);
                self.safari.pipe.inbound.push_back(packet);
            }
            let stamp = self.safari.stamp(self.now);
            self.safari
                .iface
                .poll(stamp, &mut self.safari.pipe, &mut self.safari.sockets);
            let handles: Vec<_> = self.safari.sockets.iter().map(|(h, _)| h).collect();
            for handle in handles {
                let socket = self.safari.socket(handle);
                let mut got = Vec::new();
                while socket.can_recv() {
                    socket
                        .recv(|data| {
                            got.extend_from_slice(data);
                            (data.len(), ())
                        })
                        .unwrap();
                }
                self.received.entry(handle).or_default().extend(got);
            }
        }
    }

    fn send(&mut self, handle: SocketHandle, bytes: &[u8]) {
        let mut at = 0;
        while at < bytes.len() {
            at += self.safari.socket(handle).send_slice(&bytes[at..]).unwrap();
            self.run(2);
        }
    }

    fn take_request(&mut self) -> (ConnId, Ipv6Addr, Method, Vec<u8>) {
        let at = self
            .events
            .iter()
            .position(|e| matches!(e, Event::PageRequest { .. }))
            .expect("a page request");
        match self.events.remove(at) {
            Event::PageRequest {
                conn,
                device,
                method,
                request,
            } => (conn, device, method, request),
            Event::Closed { .. } => unreachable!(),
        }
    }

    fn state(&mut self, handle: SocketHandle) -> tcp::State {
        self.safari.socket(handle).state()
    }

    fn reply(&self, handle: SocketHandle) -> String {
        String::from_utf8_lossy(self.received.get(&handle).map_or(&[][..], |r| r)).into_owned()
    }
}

fn device() -> Ipv6Addr {
    device_address(&[0x7a; 16])
}

const GET: &[u8] =
    b"GET / HTTP/1.1\r\nHost: [fdce:b51e:968f:7a7a:7a7a:7a7a:7a7a:7a7a]\r\nAccept: */*\r\n\r\n";
/// `GET` as it crosses the mesh: Accept stays on the phone.
const SENT: &[u8] = b"GET / HTTP/1.1\r\nHost: [fdce:b51e:968f:7a7a:7a7a:7a7a:7a7a:7a7a]\r\n\r\n";

fn http_response(body_len: usize) -> Vec<u8> {
    let mut response =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {body_len}\r\nConnection: close\r\n\r\n")
            .into_bytes();
    response.extend((0..body_len).map(|i| b'a' + (i % 26) as u8));
    response
}

#[test]
fn a_get_becomes_one_page_request_and_its_response_arrives_whole() {
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    assert_eq!(world.state(handle), tcp::State::Established);
    world.send(handle, GET);
    world.run(4);
    let (conn, to, method, request) = world.take_request();
    assert_eq!((to, method), (device(), Method::Get));
    assert_eq!(request, SENT);
    assert!(world.events.is_empty(), "exactly one event");

    let response = http_response(200 * 1024);
    assert!(world.stack.respond(conn, response.clone()));
    assert!(
        !world.stack.respond(conn, b"again".to_vec()),
        "one response per request"
    );
    for _ in 0..400 {
        world.run(1);
        if world.state(handle) == tcp::State::CloseWait {
            break;
        }
    }
    assert_eq!(
        world.state(handle),
        tcp::State::CloseWait,
        "the stack closed after the response"
    );
    assert_eq!(world.received[&handle], response);
    assert!(world.peak_bytes <= MEMORY_BUDGET);

    world.safari.socket(handle).close();
    world.run(10);
    assert_eq!(world.stack.connections(), 0, "the connection is forgotten");
    assert!(world.events.is_empty(), "no Closed after a response");
    assert_eq!(world.stack.held_bytes(), 0);
}

#[test]
fn only_what_the_computer_reads_crosses_the_mesh() {
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    world.send(
        handle,
        b"GET /?x=1 HTTP/1.1\r\nHost: [fd::1]\r\nUser-Agent: Mozilla/5.0 (iPhone)\r\n\
Accept: text/html\r\nAccept-Language: en-US\r\nCookie: a=1\r\nCookie: rs_bridge=x\r\n\
Origin: http://[fd::1]\r\n\r\n",
    );
    world.run(4);
    let (_, _, _, request) = world.take_request();
    assert_eq!(
        String::from_utf8(request).unwrap(),
        "GET /?x=1 HTTP/1.1\r\nHost: [fd::1]\r\nOrigin: http://[fd::1]\r\nCookie: a=1; rs_bridge=x\r\n\r\n"
    );
}

#[test]
fn icon_requests_are_answered_on_the_phone() {
    for target in [
        "/favicon.ico",
        "/apple-touch-icon.png",
        "/apple-touch-icon-precomposed.png",
    ] {
        let mut world = World::new();
        let handle = world.safari.connect(device(), 80);
        world.run(4);
        world.send(
            handle,
            format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes(),
        );
        world.run(20);
        assert!(world.events.is_empty(), "{target} never reaches the mesh");
        assert!(world.reply(handle).starts_with("HTTP/1.1 404 "), "{target}");
    }
}

#[test]
fn a_head_request_is_reported_as_head() {
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    world.send(handle, b"HEAD / HTTP/1.1\r\nHost: x\r\n\r\n");
    world.run(4);
    assert_eq!(world.take_request().2, Method::Head);
}

#[test]
fn a_request_split_across_segments_is_joined() {
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    world.send(handle, &GET[..10]);
    world.run(4);
    assert!(world.events.is_empty());
    world.send(handle, &GET[10..]);
    world.run(4);
    assert_eq!(world.take_request().3, SENT);
}

#[test]
fn unpaired_addresses_and_other_ports_are_reset() {
    let mut world = World::new();
    let stranger = world.safari.connect(device_address(&[0x11; 16]), 80);
    let other_port = world.safari.connect(device(), 443);
    world.run(4);
    assert_eq!(world.state(stranger), tcp::State::Closed);
    assert_eq!(world.state(other_port), tcp::State::Closed);
    assert_eq!(world.stack.connections(), 0);
    assert!(world.events.is_empty());
}

#[test]
fn connections_over_the_limit_are_reset() {
    let mut world = World::new();
    let handles: Vec<_> = (0..MAX_CONNECTIONS)
        .map(|_| world.safari.connect(device(), 80))
        .collect();
    world.run(4);
    assert!(
        handles
            .iter()
            .all(|&h| world.state(h) == tcp::State::Established)
    );
    let extra = world.safari.connect(device(), 80);
    world.run(4);
    assert_eq!(world.state(extra), tcp::State::Closed);
    assert_eq!(world.stack.connections(), MAX_CONNECTIONS);
    for &handle in &handles {
        world.send(handle, GET);
    }
    world.run(4);
    let requests: Vec<_> = (0..MAX_CONNECTIONS)
        .map(|_| world.take_request().0)
        .collect();
    for conn in requests {
        assert!(world.stack.respond(conn, http_response(4096)));
    }
    world.run(40);
    assert!(
        handles
            .iter()
            .all(|&h| world.received[&h].len() == http_response(4096).len())
    );
    assert!(world.peak_bytes <= MEMORY_BUDGET);
}

#[test]
fn the_budget_resets_a_connection_that_waits_too_long() {
    let mut world = World::new();
    let silent = world.safari.connect(device(), 80);
    let answered_late = world.safari.connect(device(), 80);
    world.run(4);
    world.send(silent, &GET[..20]);
    world.send(answered_late, GET);
    world.run(4);
    let (conn, ..) = world.take_request();
    let steps = (CONNECTION_BUDGET.as_millis() / 5) as usize;
    world.run(steps - 30);
    assert_eq!(world.state(silent), tcp::State::Established);
    world.run(40);
    assert_eq!(
        world.state(silent),
        tcp::State::Closed,
        "reset at the budget"
    );
    assert_eq!(world.state(answered_late), tcp::State::Closed);
    assert_eq!(world.events, vec![Event::Closed { conn }]);
    assert!(!world.stack.respond(conn, http_response(10)), "too late");
    assert_eq!(world.stack.connections(), 0);
}

#[test]
fn bad_requests_are_answered_locally() {
    let big = format!(
        "POST /action HTTP/1.1\r\nHost: x\r\nContent-Type: {FORM}\r\nContent-Length: 1025\r\n\r\n{}",
        "a".repeat(1025)
    );
    for (request, status) in [
        (
            &b"PUT / HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\nhi"[..],
            "405",
        ),
        (
            b"POST /action HTTP/1.1\r\nHost: x\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nhi",
            "415",
        ),
        (
            b"POST /action HTTP/1.1\r\nHost: x\r\nContent-Length: 2\r\n\r\nhi",
            "415",
        ),
        (big.as_bytes(), "413"),
        (b"GET / HTTP/1.1\r\nContent-Length: 4\r\n\r\nbody", "413"),
        (
            b"GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "413",
        ),
        (b"\x01\x02\x03\r\n\r\n", "400"),
    ] {
        let mut world = World::new();
        let handle = world.safari.connect(device(), 80);
        world.run(4);
        world.send(handle, request);
        world.run(20);
        assert!(world.events.is_empty(), "never reaches the mesh");
        assert!(
            world
                .reply(handle)
                .starts_with(&format!("HTTP/1.1 {status} ")),
            "{}",
            world.reply(handle)
        );
        assert_eq!(world.state(handle), tcp::State::CloseWait);
    }
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    let mut long = b"GET / HTTP/1.1\r\nX: ".to_vec();
    long.resize(9000, b'a');
    world.send(handle, &long);
    world.run(20);
    assert!(world.events.is_empty());
    assert!(world.reply(handle).starts_with("HTTP/1.1 431 "));
}

const FORM: &str = "application/x-www-form-urlencoded";

#[test]
fn a_small_form_crosses_with_its_body_and_only_the_headers_the_computer_reads() {
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    let head = format!(
        "POST /action HTTP/1.1\r\nHost: [fdce:b51e:968f:7a7a:7a7a:7a7a:7a7a:7a7a]\r\nOrigin: http://[fdce:b51e:968f:7a7a:7a7a:7a7a:7a7a:7a7a]\r\nCookie: rs_bridge=x\r\nAccept: */*\r\nUser-Agent: Safari\r\nContent-Type: {FORM}\r\nContent-Length: 20\r\nSec-Fetch-Site: same-origin\r\n\r\n"
    );
    world.send(handle, head.as_bytes());
    world.send(handle, b"t=abc&a=");
    world.run(4);
    assert!(world.events.is_empty(), "waits for the whole body");
    world.send(handle, b"announce&x=");
    world.run(4);
    assert!(world.events.is_empty());
    world.send(handle, b"1");
    world.run(4);
    let (conn, _, method, request) = world.take_request();
    assert_eq!(method, Method::Post);
    assert_eq!(
        String::from_utf8(request).unwrap(),
        format!(
            "POST /action HTTP/1.1\r\nHost: [fdce:b51e:968f:7a7a:7a7a:7a7a:7a7a:7a7a]\r\nOrigin: http://[fdce:b51e:968f:7a7a:7a7a:7a7a:7a7a:7a7a]\r\nCookie: rs_bridge=x\r\nContent-Type: {FORM}\r\nContent-Length: 20\r\nSec-Fetch-Site: same-origin\r\n\r\nt=abc&a=announce&x=1"
        )
    );
    assert!(world.stack.respond(conn, http_response(0)));
    world.run(20);
    assert!(world.reply(handle).starts_with("HTTP/1.1 200 "));

    // A form whose body never comes ends with the connection.
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    world.send(
        handle,
        format!("POST /action HTTP/1.1\r\nHost: x\r\nContent-Type: {FORM}\r\nContent-Length: 9\r\n\r\nt=a").as_bytes(),
    );
    world.safari.socket(handle).close();
    world.run(20);
    assert!(world.events.is_empty());
    assert_eq!(world.stack.connections(), 0);
}

#[test]
fn fail_resets_and_oversize_responses_are_replaced() {
    let mut world = World::new();
    let failed = world.safari.connect(device(), 80);
    let oversize = world.safari.connect(device(), 80);
    world.run(4);
    world.send(failed, GET);
    world.send(oversize, GET);
    world.run(4);
    let first = world.take_request().0;
    let second = world.take_request().0;
    assert!(world.stack.fail(first));
    assert!(!world.stack.fail(first));
    assert!(world.stack.respond(second, vec![b'x'; MAX_RESPONSE + 1]));
    world.run(40);
    let states = [world.state(failed), world.state(oversize)];
    let replies = [world.reply(failed), world.reply(oversize)];
    let failed_at = states
        .iter()
        .position(|s| *s == tcp::State::Closed)
        .expect("one reset");
    assert!(replies[failed_at].is_empty());
    assert!(replies[1 - failed_at].starts_with("HTTP/1.1 502 "));
    assert!(world.events.is_empty());
}

#[test]
fn responses_beyond_the_memory_budget_are_replaced() {
    let mut world = World::new();
    let first = world.safari.connect(device(), 80);
    let second = world.safari.connect(device(), 80);
    world.run(4);
    world.send(first, GET);
    world.send(second, GET);
    world.run(4);
    let a = world.take_request().0;
    let b = world.take_request().0;
    let big = http_response(MAX_RESPONSE - 100);
    assert!(world.stack.respond(a, big.clone()));
    assert!(world.stack.respond(b, big.clone()));
    assert!(world.stack.held_bytes() <= MEMORY_BUDGET);
    for _ in 0..2000 {
        world.run(1);
        if [first, second]
            .iter()
            .all(|&h| world.safari.socket(h).state() == tcp::State::CloseWait)
        {
            break;
        }
    }
    let replies = [world.reply(first), world.reply(second)];
    assert_eq!(
        replies
            .iter()
            .filter(|r| r.as_bytes() == big.as_slice())
            .count(),
        1
    );
    assert_eq!(
        replies
            .iter()
            .filter(|r| r.starts_with("HTTP/1.1 503 "))
            .count(),
        1
    );
    assert!(world.peak_bytes <= MEMORY_BUDGET);
}

#[test]
fn removing_a_device_and_shedding_end_connections() {
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    world.send(handle, GET);
    world.run(4);
    let (conn, ..) = world.take_request();
    world.stack.set_devices(&[]);
    world.run(4);
    assert_eq!(world.state(handle), tcp::State::Closed);
    assert_eq!(world.events, vec![Event::Closed { conn }]);
    world.events.clear();

    world.stack.set_devices(&[device()]);
    let waiting = world.safari.connect(device(), 80);
    let reading = world.safari.connect(device(), 80);
    world.run(4);
    world.send(waiting, GET);
    world.run(4);
    let (conn, ..) = world.take_request();
    world.stack.shed(world.now);
    assert_eq!(world.stack.connections(), 0);
    assert!(world.stack.held_bytes() < 1024, "only the resets wait");
    world.run(4);
    assert_eq!(
        world.events,
        vec![Event::Closed { conn }],
        "reported by the next poll"
    );
    assert_eq!(world.state(waiting), tcp::State::Closed);
    assert_eq!(world.state(reading), tcp::State::Closed);

    let again = world.safari.connect(device(), 80);
    world.run(4);
    assert_eq!(
        world.state(again),
        tcp::State::Established,
        "the stack works after shedding"
    );
}

#[test]
fn a_client_that_resets_is_forgotten() {
    let mut world = World::new();
    let handle = world.safari.connect(device(), 80);
    world.run(4);
    world.send(handle, GET);
    world.run(4);
    let (conn, ..) = world.take_request();
    world.safari.socket(handle).abort();
    world.run(4);
    assert_eq!(world.events, vec![Event::Closed { conn }]);
    assert_eq!(world.stack.connections(), 0);
    assert!(!world.stack.respond(conn, http_response(1)));
}

#[test]
fn next_poll_reports_the_budget() {
    let mut world = World::new();
    assert_eq!(world.stack.next_poll(world.now), None);
    let _handle = world.safari.connect(device(), 80);
    world.run(4);
    let next = world.stack.next_poll(world.now).expect("a deadline");
    assert!(next <= world.now + CONNECTION_BUDGET);
}
