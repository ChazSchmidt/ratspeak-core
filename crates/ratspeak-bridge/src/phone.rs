//! The phone's end of the bridge: a userspace TCP stack inside the packet tunnel.
//!
//! [`PhoneStack`] ends Safari's TCP connections to paired device addresses on port 80 and
//! hands each HTTP request head to the host as [`Event::PageRequest`]. The host carries it as
//! one `/page` Link request and gives the reply back with [`PhoneStack::respond`] (or a
//! [`page::failure_response`](crate::page::failure_response)); the stack writes it, closes,
//! and forgets the connection.
//!
//! One task owns the stack. For each packet the tunnel reads, call [`input`](PhoneStack::input);
//! then [`poll`](PhoneStack::poll), and write every [`output`](PhoneStack::output) packet
//! back to the tunnel. Poll again after `respond` or `fail`, and at
//! [`next_poll`](PhoneStack::next_poll). Times are any monotonic clock.
//!
//! What it refuses, cheaply and before TCP sees it: packets not from
//! [`PHONE_ADDR`] or not to the prefix, fragments and extension headers (dropped); UDP (port
//! unreachable) and other protocols (administratively prohibited), both ICMPv6 errors at most
//! [`ICMP_ERRORS_PER_SEC`]; and any TCP segment that is not part of a connection or a SYN to
//! a paired address on port 80 within the limits (an RST).

use std::collections::VecDeque;
use std::net::Ipv6Addr;
use std::time::{Duration, Instant};

use smoltcp::iface::{Config, Interface, Route, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp;
use smoltcp::time::Instant as StackInstant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, IpListenEndpoint};

use crate::addr::{PHONE_ADDR, PREFIX, PREFIX_LEN, STACK_ADDR, in_prefix, is_reserved};
use crate::limits::{
    CONNECTION_BUDGET, DRAIN_BUDGET, ICMP_ERRORS_PER_SEC, MAX_CONNECTIONS, MAX_DEVICES,
    MAX_REQUEST, MAX_RESPONSE, MEMORY_BUDGET, MTU, PACKET_QUEUE, RX_BUFFER, TX_BUFFER,
};
use crate::page::{self, Failure, Method, ParseError};
use crate::wire::ErrorCode;

const HTTP_PORT: u16 = 80;
const IPV6_HEADER: usize = 40;
const PROTO_TCP: u8 = 6;
const PROTO_UDP: u8 = 17;
const PROTO_ICMPV6: u8 = 58;
/// Extension headers, ESP, AH and No Next Header: dropped unanswered.
const DROPPED_HEADERS: [u8; 11] = [0, 43, 44, 50, 51, 59, 60, 135, 139, 140, 253];
const EXPERIMENTAL_HEADER: u8 = 254;
const ICMP_UNREACHABLE: u8 = 1;
const CODE_ADMIN_PROHIBITED: u8 = 1;
const CODE_PORT_UNREACHABLE: u8 = 4;
const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const ACK: u8 = 0x10;

/// One TCP connection, as long as the stack holds it. Never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnId(u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A whole request head arrived on `conn` for `device`: carry `request` as one `/page`
    /// request, then [`respond`](PhoneStack::respond) or [`fail`](PhoneStack::fail).
    PageRequest {
        conn: ConnId,
        device: Ipv6Addr,
        method: Method,
        request: Vec<u8>,
    },
    /// `conn` ended while its request was out (reset, budget, device removed or shed); drop
    /// its reply.
    Closed { conn: ConnId },
}

enum Phase {
    Reading(Vec<u8>),
    Waiting,
    Writing {
        data: Vec<u8>,
        sent: usize,
    },
    Draining,
    /// Aborted or finished; removed after the next egress.
    Done,
}

struct Conn {
    id: ConnId,
    handle: SocketHandle,
    device: Ipv6Addr,
    port: u16,
    method: Method,
    deadline: Instant,
    drain_started: bool,
    phase: Phase,
}

impl Conn {
    fn held_bytes(&self) -> usize {
        RX_BUFFER
            + TX_BUFFER
            + match &self.phase {
                Phase::Reading(buffer) => buffer.capacity(),
                Phase::Writing { data, .. } => data.len(),
                _ => 0,
            }
    }
}

#[derive(Default)]
struct Tunnel {
    inbound: VecDeque<Vec<u8>>,
    outbound: VecDeque<Vec<u8>>,
    bytes: usize,
}

impl Tunnel {
    fn send(&mut self, packet: Vec<u8>) {
        if self.outbound.len() < PACKET_QUEUE {
            self.bytes += packet.len();
            self.outbound.push_back(packet);
        }
    }
}

struct Rx(Vec<u8>);

impl RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

struct Tx<'a>(&'a mut VecDeque<Vec<u8>>, &'a mut usize);

impl TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut packet = vec![0; len];
        let result = f(&mut packet);
        if self.0.len() < PACKET_QUEUE {
            *self.1 += len;
            self.0.push_back(packet);
        }
        result
    }
}

impl Device for Tunnel {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;

    fn receive(&mut self, _: StackInstant) -> Option<(Rx, Tx<'_>)> {
        let packet = self.inbound.pop_front()?;
        self.bytes -= packet.len();
        Some((Rx(packet), Tx(&mut self.outbound, &mut self.bytes)))
    }

    fn transmit(&mut self, _: StackInstant) -> Option<Tx<'_>> {
        (self.outbound.len() < PACKET_QUEUE).then_some(Tx(&mut self.outbound, &mut self.bytes))
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = MTU;
        caps
    }
}

/// The tunnel's TCP stack for bridge pages. See the [module docs](self).
/// What the stack did with what the tunnel gave it, for the tunnel's diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Stats {
    pub packets: u64,
    pub not_ipv6: u64,
    pub wrong_source: u64,
    pub outside_prefix: u64,
    pub bad_tcp: u64,
    pub accepted: u64,
    pub resets: u64,
    pub icmp_errors: u64,
    pub requests: u64,
    pub sent: u64,
    /// The last source refused for not being the phone's own address.
    pub last_wrong_source: Option<Ipv6Addr>,
}

/// How many TCP headers [`PhoneStack::trace`] keeps.
const TRACE_LEN: usize = 64;

pub struct PhoneStack {
    stats: Stats,
    trace: VecDeque<String>,
    epoch: Instant,
    iface: Interface,
    sockets: SocketSet<'static>,
    tunnel: Tunnel,
    devices: Vec<Ipv6Addr>,
    conns: Vec<Conn>,
    next_id: u64,
    events: Vec<Event>,
    icmp_window: Option<Instant>,
    icmp_sent: u32,
}

impl PhoneStack {
    pub fn new(now: Instant) -> Self {
        let mut tunnel = Tunnel::default();
        let mut config = Config::new(HardwareAddress::Ip);
        config.random_seed = u64::from_le_bytes(crate::random());
        let mut iface = Interface::new(config, &mut tunnel, StackInstant::ZERO);
        iface.update_ip_addrs(|addrs| {
            let _ = addrs.push(IpCidr::new(IpAddress::Ipv6(STACK_ADDR), PREFIX_LEN));
        });
        // AnyIP: the stack answers for every address in the prefix it routes to itself.
        iface.routes_mut().update(|routes| {
            let _ = routes.push(Route {
                cidr: IpCidr::new(IpAddress::Ipv6(PREFIX), PREFIX_LEN),
                via_router: IpAddress::Ipv6(STACK_ADDR),
                preferred_until: None,
                expires_at: None,
            });
        });
        iface.set_any_ip(true);
        Self {
            stats: Stats::default(),
            trace: VecDeque::new(),
            epoch: now,
            iface,
            sockets: SocketSet::new(Vec::new()),
            tunnel,
            devices: Vec::new(),
            conns: Vec::new(),
            next_id: 0,
            events: Vec::new(),
            icmp_window: None,
            icmp_sent: 0,
        }
    }

    /// The paired devices' addresses; connections to any other end.
    pub fn set_devices(&mut self, devices: &[Ipv6Addr]) {
        let mut list: Vec<Ipv6Addr> = devices
            .iter()
            .copied()
            .filter(|addr| in_prefix(addr) && !is_reserved(addr))
            .collect();
        list.sort_unstable();
        list.dedup();
        list.truncate(MAX_DEVICES);
        self.devices = list;
        for at in 0..self.conns.len() {
            if !self.devices.contains(&self.conns[at].device) {
                self.abort(at, true);
            }
        }
    }

    /// One packet read from the tunnel.
    pub fn input(&mut self, packet: &[u8], now: Instant) {
        self.stats.packets += 1;
        let Some(ip) = Ipv6Header::parse(packet) else {
            self.stats.not_ipv6 += 1;
            return;
        };
        if ip.src != PHONE_ADDR {
            self.stats.wrong_source += 1;
            self.stats.last_wrong_source = Some(ip.src);
            return;
        }
        if !in_prefix(&ip.dst) {
            self.stats.outside_prefix += 1;
            return;
        }
        match ip.next {
            PROTO_TCP => self.tcp_input(packet, &ip, now),
            PROTO_UDP => self.icmp_error(packet, &ip, CODE_PORT_UNREACHABLE, now),
            PROTO_ICMPV6 | EXPERIMENTAL_HEADER => {}
            next if DROPPED_HEADERS.contains(&next) => {}
            _ => self.icmp_error(packet, &ip, CODE_ADMIN_PROHIBITED, now),
        }
    }

    /// Runs TCP and returns what happened since the last call.
    pub fn poll(&mut self, now: Instant) -> Vec<Event> {
        let stamp = self.stamp(now);
        self.iface.poll(stamp, &mut self.tunnel, &mut self.sockets);
        self.service(now);
        self.iface
            .poll_egress(stamp, &mut self.tunnel, &mut self.sockets);
        self.reap();
        std::mem::take(&mut self.events)
    }

    /// When to poll next if no packet arrives first.
    pub fn next_poll(&mut self, now: Instant) -> Option<Instant> {
        let stamp = self.stamp(now);
        let stack = self
            .iface
            .poll_at(stamp, &self.sockets)
            .map(|at| self.epoch + Duration::from_micros(at.total_micros().max(0) as u64));
        let deadline = self.conns.iter().map(|c| c.deadline).min();
        match (stack, deadline) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Writes `response` (whole HTTP response bytes) on `conn` and closes it after; `false` if
    /// `conn` is not waiting for one. A response over [`MAX_RESPONSE`] or the memory budget is
    /// replaced by a short error page.
    pub fn respond(&mut self, conn: ConnId, response: Vec<u8>) -> bool {
        let used = self.held_bytes();
        let Some(c) = self.conns.iter_mut().find(|c| c.id == conn) else {
            return false;
        };
        if !matches!(c.phase, Phase::Waiting) {
            return false;
        }
        let data = if response.len() > MAX_RESPONSE {
            page::failure_response(Failure::BadReply, c.method)
        } else if used + response.len() > MEMORY_BUDGET {
            page::failure_response(Failure::Refused(ErrorCode::Busy), c.method)
        } else {
            response
        };
        c.phase = Phase::Writing { data, sent: 0 };
        true
    }

    /// Resets `conn`; `false` if the stack no longer holds it.
    pub fn fail(&mut self, conn: ConnId) -> bool {
        match self.conns.iter().position(|c| c.id == conn) {
            Some(at) if !matches!(self.conns[at].phase, Phase::Done) => {
                self.abort(at, false);
                true
            }
            _ => false,
        }
    }

    /// The next packet to write to the tunnel.
    pub fn output(&mut self) -> Option<Vec<u8>> {
        let packet = self.tunnel.outbound.pop_front()?;
        self.tunnel.bytes -= packet.len();
        self.stats.sent += 1;
        self.note("out", &packet);
        Some(packet)
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// The last TCP headers in and out (never payloads), with each known connection's state after
    /// its packet: what to read when a connection fails on a real device.
    pub fn trace(&self) -> Vec<String> {
        self.trace.iter().cloned().collect()
    }

    fn push_trace(&mut self, line: String) {
        if self.trace.len() == TRACE_LEN {
            self.trace.pop_front();
        }
        self.trace.push_back(line);
    }

    fn note(&mut self, direction: &str, packet: &[u8]) {
        if packet.len() < IPV6_HEADER + 20 || packet[6] != PROTO_TCP {
            return;
        }
        let tcp = &packet[IPV6_HEADER..];
        let word = |at: usize| u32::from_be_bytes([tcp[at], tcp[at + 1], tcp[at + 2], tcp[at + 3]]);
        let offset = (usize::from(tcp[12] >> 4) * 4).clamp(20, tcp.len());
        let flags = tcp[13];
        let names: String = [
            (SYN, 'S'),
            (ACK, 'A'),
            (FIN, 'F'),
            (RST, 'R'),
            (0x08, 'P'),
            (0x40, 'E'),
            (0x80, 'C'),
        ]
        .iter()
        .filter(|(bit, _)| flags & bit != 0)
        .map(|(_, name)| *name)
        .collect();
        let options: String = tcp[20..offset].iter().map(|b| format!("{b:02x}")).collect();
        let line = format!(
            "{direction} {}>{} {names} seq={} ack={} win={} len={} opts={options}",
            u16::from_be_bytes([tcp[0], tcp[1]]),
            u16::from_be_bytes([tcp[2], tcp[3]]),
            word(4),
            word(8),
            u16::from_be_bytes([tcp[14], tcp[15]]),
            tcp.len() - offset,
        );
        self.push_trace(line);
    }

    fn note_state(&mut self, at: usize) {
        let state = self
            .sockets
            .get::<tcp::Socket>(self.conns[at].handle)
            .state();
        self.push_trace(format!("   state {state}"));
    }

    /// Drops every connection (each gets an RST) and queued input, for memory pressure.
    pub fn shed(&mut self, now: Instant) {
        for at in 0..self.conns.len() {
            self.abort(at, true);
        }
        self.tunnel.bytes -= self.tunnel.inbound.iter().map(Vec::len).sum::<usize>();
        self.tunnel.inbound = VecDeque::new();
        let stamp = self.stamp(now);
        self.iface
            .poll_egress(stamp, &mut self.tunnel, &mut self.sockets);
        self.reap();
        self.conns.shrink_to_fit();
    }

    /// Open connections.
    pub fn connections(&self) -> usize {
        self.conns
            .iter()
            .filter(|c| !matches!(c.phase, Phase::Done))
            .count()
    }

    /// Bytes held against [`MEMORY_BUDGET`].
    pub fn held_bytes(&self) -> usize {
        self.conns.iter().map(Conn::held_bytes).sum::<usize>() + self.tunnel.bytes
    }

    fn stamp(&self, now: Instant) -> StackInstant {
        StackInstant::from_micros(now.saturating_duration_since(self.epoch).as_micros() as i64)
    }

    fn tcp_input(&mut self, packet: &[u8], ip: &Ipv6Header, now: Instant) {
        self.note("in", packet);
        let Some(segment) = TcpSegment::parse(packet, ip) else {
            self.stats.bad_tcp += 1;
            return;
        };
        let known = self
            .conns
            .iter()
            .position(|c| c.device == ip.dst && c.port == segment.src_port);
        if segment.dst_port == HTTP_PORT
            && let Some(at) = known
            && !matches!(self.conns[at].phase, Phase::Done)
        {
            self.deliver(packet, now);
            self.note_state(at);
            self.check_reverted(at);
            return;
        }
        if segment.flags & RST != 0 {
            return;
        }
        if segment.flags & (SYN | ACK) == SYN
            && segment.dst_port == HTTP_PORT
            && known.is_none()
            && self.devices.contains(&ip.dst)
            && self.connections() < MAX_CONNECTIONS
            && self.held_bytes() + RX_BUFFER + TX_BUFFER <= MEMORY_BUDGET
            && self.tunnel.inbound.len() < PACKET_QUEUE
            && self.accept(packet, ip, &segment, now)
        {
            self.stats.accepted += 1;
            return;
        }
        self.reset(ip, &segment);
    }

    /// Opens a listener for exactly this SYN's address and lets it take the SYN.
    fn accept(
        &mut self,
        packet: &[u8],
        ip: &Ipv6Header,
        segment: &TcpSegment,
        now: Instant,
    ) -> bool {
        let mut socket = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; RX_BUFFER]),
            tcp::SocketBuffer::new(vec![0; TX_BUFFER]),
        );
        let endpoint = IpListenEndpoint {
            addr: Some(IpAddress::Ipv6(ip.dst)),
            port: HTTP_PORT,
        };
        if socket.listen(endpoint).is_err() {
            return false;
        }
        let handle = self.sockets.add(socket);
        self.deliver(packet, now);
        let socket = self.sockets.get::<tcp::Socket>(handle);
        let state = socket.state();
        self.push_trace(format!("   accept state {state}"));
        let socket = self.sockets.get::<tcp::Socket>(handle);
        let taken = socket.state() == tcp::State::SynReceived
            && socket.remote_endpoint().map(|e| e.port) == Some(segment.src_port);
        if !taken {
            self.sockets.remove(handle);
            return false;
        }
        self.next_id += 1;
        self.conns.push(Conn {
            id: ConnId(self.next_id),
            handle,
            device: ip.dst,
            port: segment.src_port,
            method: Method::Get,
            deadline: now + CONNECTION_BUDGET,
            drain_started: false,
            phase: Phase::Reading(Vec::new()),
        });
        true
    }

    fn deliver(&mut self, packet: &[u8], now: Instant) {
        if self.tunnel.inbound.len() >= PACKET_QUEUE {
            return;
        }
        self.tunnel.bytes += packet.len();
        self.tunnel.inbound.push_back(packet.to_vec());
        let stamp = self.stamp(now);
        while !matches!(
            self.iface
                .poll_ingress_single(stamp, &mut self.tunnel, &mut self.sockets),
            smoltcp::iface::PollIngressSingleResult::None
        ) {}
    }

    /// A SYN-RECEIVED socket reset by the peer listens again; it must not take another SYN.
    fn check_reverted(&mut self, at: usize) {
        let socket = self.sockets.get::<tcp::Socket>(self.conns[at].handle);
        if matches!(socket.state(), tcp::State::Listen | tcp::State::Closed) {
            self.abort(at, true);
        }
    }

    fn abort(&mut self, at: usize, report: bool) {
        let conn = &mut self.conns[at];
        if matches!(conn.phase, Phase::Done) {
            return;
        }
        if report && matches!(conn.phase, Phase::Waiting) {
            self.events.push(Event::Closed { conn: conn.id });
        }
        conn.phase = Phase::Done;
        self.sockets.get_mut::<tcp::Socket>(conn.handle).abort();
    }

    fn service(&mut self, now: Instant) {
        for at in 0..self.conns.len() {
            if matches!(self.conns[at].phase, Phase::Done) {
                continue;
            }
            let socket = self.sockets.get::<tcp::Socket>(self.conns[at].handle);
            if now >= self.conns[at].deadline
                || matches!(socket.state(), tcp::State::Listen | tcp::State::Closed)
            {
                self.abort(at, true);
                continue;
            }
            let conn = &mut self.conns[at];
            let socket = self.sockets.get_mut::<tcp::Socket>(conn.handle);
            match &mut conn.phase {
                Phase::Reading(buffer) => {
                    while socket.can_recv() && buffer.len() < MAX_REQUEST {
                        let room = MAX_REQUEST - buffer.len();
                        let _ = socket.recv(|data| {
                            let n = data.len().min(room);
                            buffer.extend_from_slice(&data[..n]);
                            (n, ())
                        });
                    }
                    let next = match page::parse_request(buffer) {
                        Ok(request) if page::is_icon_request(request.target) => {
                            conn.method = request.method;
                            Some(Phase::Writing {
                                data: page::status_response(404),
                                sent: 0,
                            })
                        }
                        Ok(request) => match page::minimal_request(&request, buffer) {
                            Some(head) => {
                                conn.method = request.method;
                                self.stats.requests += 1;
                                self.events.push(Event::PageRequest {
                                    conn: conn.id,
                                    device: conn.device,
                                    method: request.method,
                                    request: head,
                                });
                                Some(Phase::Waiting)
                            }
                            // A form's body is still on its way.
                            None if peer_finished(socket) => {
                                socket.abort();
                                Some(Phase::Done)
                            }
                            None => None,
                        },
                        Err(ParseError::Incomplete) if peer_finished(socket) => {
                            socket.abort();
                            Some(Phase::Done)
                        }
                        Err(ParseError::Incomplete) => None,
                        Err(error) => Some(Phase::Writing {
                            data: page::status_response(error.status().unwrap_or(400)),
                            sent: 0,
                        }),
                    };
                    if let Some(next) = next {
                        conn.phase = next;
                    }
                }
                Phase::Waiting => discard(socket),
                Phase::Writing { data, sent } => {
                    discard(socket);
                    if !conn.drain_started {
                        conn.drain_started = true;
                        conn.deadline = now + DRAIN_BUDGET;
                    }
                    if socket.can_send() {
                        *sent += socket.send_slice(&data[*sent..]).unwrap_or(0);
                    }
                    if *sent == data.len() {
                        socket.close();
                        conn.phase = Phase::Draining;
                    }
                }
                Phase::Draining => {
                    discard(socket);
                    if socket.state() == tcp::State::TimeWait {
                        conn.phase = Phase::Done;
                    }
                }
                Phase::Done => {}
            }
        }
    }

    fn reap(&mut self) {
        let sockets = &mut self.sockets;
        self.conns.retain(|conn| {
            let done = matches!(conn.phase, Phase::Done);
            if done {
                sockets.remove(conn.handle);
            }
            !done
        });
    }

    fn reset(&mut self, ip: &Ipv6Header, segment: &TcpSegment) {
        let (seq, ack, flags) = if segment.flags & ACK != 0 {
            (segment.ack, 0, RST)
        } else {
            let len = segment.payload_len as u32
                + u32::from(segment.flags & SYN != 0)
                + u32::from(segment.flags & FIN != 0);
            (0, segment.seq.wrapping_add(len), RST | ACK)
        };
        let mut tcp = [0u8; 20];
        tcp[0..2].copy_from_slice(&segment.dst_port.to_be_bytes());
        tcp[2..4].copy_from_slice(&segment.src_port.to_be_bytes());
        tcp[4..8].copy_from_slice(&seq.to_be_bytes());
        tcp[8..12].copy_from_slice(&ack.to_be_bytes());
        tcp[12] = 5 << 4;
        tcp[13] = flags;
        let packet = build_packet(ip.dst, PROTO_TCP, &tcp, 16);
        self.tunnel.send(packet);
        self.stats.resets += 1;
    }

    fn icmp_error(&mut self, packet: &[u8], ip: &Ipv6Header, code: u8, now: Instant) {
        match self.icmp_window {
            Some(start) if now.saturating_duration_since(start) < Duration::from_secs(1) => {
                if self.icmp_sent >= ICMP_ERRORS_PER_SEC {
                    return;
                }
            }
            _ => {
                self.icmp_window = Some(now);
                self.icmp_sent = 0;
            }
        }
        self.icmp_sent += 1;
        let quoted = &packet[..packet.len().min(MTU - IPV6_HEADER - 8)];
        let mut body = Vec::with_capacity(8 + quoted.len());
        body.extend_from_slice(&[ICMP_UNREACHABLE, code, 0, 0, 0, 0, 0, 0]);
        body.extend_from_slice(quoted);
        let packet = build_packet(ip.dst, PROTO_ICMPV6, &body, 2);
        self.tunnel.send(packet);
        self.stats.icmp_errors += 1;
    }
}

/// The peer sent its FIN, so no more of the request can come.
fn peer_finished(socket: &tcp::Socket<'_>) -> bool {
    matches!(
        socket.state(),
        tcp::State::CloseWait | tcp::State::LastAck | tcp::State::Closing | tcp::State::TimeWait
    )
}

fn discard(socket: &mut tcp::Socket<'_>) {
    while socket.can_recv() {
        if socket.recv(|data| (data.len(), ())).is_err() {
            break;
        }
    }
}

struct Ipv6Header {
    src: Ipv6Addr,
    dst: Ipv6Addr,
    next: u8,
}

impl Ipv6Header {
    fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() < IPV6_HEADER || packet.len() > MTU || packet[0] >> 4 != 6 {
            return None;
        }
        let payload = usize::from(u16::from_be_bytes([packet[4], packet[5]]));
        if IPV6_HEADER + payload != packet.len() {
            return None;
        }
        let addr = |at: usize| {
            <[u8; 16]>::try_from(&packet[at..at + 16])
                .ok()
                .map(Ipv6Addr::from)
        };
        Some(Self {
            next: packet[6],
            src: addr(8)?,
            dst: addr(24)?,
        })
    }
}

struct TcpSegment {
    src_port: u16,
    dst_port: u16,
    seq: u32,
    ack: u32,
    flags: u8,
    payload_len: usize,
}

impl TcpSegment {
    fn parse(packet: &[u8], ip: &Ipv6Header) -> Option<Self> {
        let tcp = &packet[IPV6_HEADER..];
        if tcp.len() < 20 {
            return None;
        }
        let offset = usize::from(tcp[12] >> 4) * 4;
        if offset < 20 || offset > tcp.len() {
            return None;
        }
        if checksum(&ip.src, &ip.dst, PROTO_TCP, tcp) != 0 {
            return None;
        }
        let word = |at: usize| u32::from_be_bytes([tcp[at], tcp[at + 1], tcp[at + 2], tcp[at + 3]]);
        Some(Self {
            src_port: u16::from_be_bytes([tcp[0], tcp[1]]),
            dst_port: u16::from_be_bytes([tcp[2], tcp[3]]),
            seq: word(4),
            ack: word(8),
            flags: tcp[13],
            payload_len: tcp.len() - offset,
        })
    }
}

/// An IPv6 packet from `src` to the phone, its checksum (at `checksum_at` in `upper`) filled.
fn build_packet(src: Ipv6Addr, next: u8, upper: &[u8], checksum_at: usize) -> Vec<u8> {
    let mut packet = Vec::with_capacity(IPV6_HEADER + upper.len());
    packet.extend_from_slice(&[0x60, 0, 0, 0]);
    packet.extend_from_slice(&(upper.len() as u16).to_be_bytes());
    packet.extend_from_slice(&[next, 64]);
    packet.extend_from_slice(&src.octets());
    packet.extend_from_slice(&PHONE_ADDR.octets());
    packet.extend_from_slice(upper);
    let sum = checksum(&src, &PHONE_ADDR, next, &packet[IPV6_HEADER..]);
    packet[IPV6_HEADER + checksum_at..IPV6_HEADER + checksum_at + 2]
        .copy_from_slice(&sum.to_be_bytes());
    packet
}

/// The Internet checksum over the IPv6 pseudo-header and `upper`; zero when `upper` carries a
/// correct one.
fn checksum(src: &Ipv6Addr, dst: &Ipv6Addr, next: u8, upper: &[u8]) -> u16 {
    let mut sum = 0u32;
    let mut add = |bytes: &[u8]| {
        for chunk in bytes.chunks(2) {
            let word = u16::from_be_bytes([chunk[0], *chunk.get(1).unwrap_or(&0)]);
            sum = sum.wrapping_add(u32::from(word));
        }
    };
    add(&src.octets());
    add(&dst.octets());
    add(&(upper.len() as u32).to_be_bytes());
    add(&[0, 0, 0, next]);
    add(upper);
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addr::device_address;

    fn device() -> Ipv6Addr {
        device_address(&[0x42; 16])
    }

    fn tcp_packet(
        src: Ipv6Addr,
        dst: Ipv6Addr,
        src_port: u16,
        dst_port: u16,
        seq: u32,
        flags: u8,
        payload: &[u8],
    ) -> Vec<u8> {
        let mut tcp = vec![0u8; 20];
        tcp[0..2].copy_from_slice(&src_port.to_be_bytes());
        tcp[2..4].copy_from_slice(&dst_port.to_be_bytes());
        tcp[4..8].copy_from_slice(&seq.to_be_bytes());
        tcp[12] = 5 << 4;
        tcp[13] = flags;
        tcp[14..16].copy_from_slice(&8192u16.to_be_bytes());
        tcp.extend_from_slice(payload);
        let mut packet = vec![0x60, 0, 0, 0];
        packet.extend_from_slice(&(tcp.len() as u16).to_be_bytes());
        packet.extend_from_slice(&[PROTO_TCP, 64]);
        packet.extend_from_slice(&src.octets());
        packet.extend_from_slice(&dst.octets());
        let sum = checksum(&src, &dst, PROTO_TCP, &tcp);
        tcp[16..18].copy_from_slice(&sum.to_be_bytes());
        packet.extend_from_slice(&tcp);
        packet
    }

    fn other_packet(next: u8, dst: Ipv6Addr, len: usize) -> Vec<u8> {
        let mut packet = vec![0x60, 0, 0, 0];
        packet.extend_from_slice(&(len as u16).to_be_bytes());
        packet.extend_from_slice(&[next, 64]);
        packet.extend_from_slice(&PHONE_ADDR.octets());
        packet.extend_from_slice(&dst.octets());
        packet.resize(IPV6_HEADER + len, 0xab);
        packet
    }

    fn drain(stack: &mut PhoneStack) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| stack.output()).collect()
    }

    #[test]
    fn checksum_matches_a_known_segment() {
        let packet = tcp_packet(PHONE_ADDR, device(), 1000, 80, 7, SYN, b"");
        let ip = Ipv6Header::parse(&packet).unwrap();
        assert_eq!(checksum(&ip.src, &ip.dst, PROTO_TCP, &packet[40..]), 0);
        let mut bad = packet.clone();
        bad[50] ^= 1;
        let ip = Ipv6Header::parse(&bad).unwrap();
        assert!(TcpSegment::parse(&bad, &ip).is_none());
    }

    #[test]
    fn syn_to_an_unpaired_address_is_reset() {
        let t = Instant::now();
        let mut stack = PhoneStack::new(t);
        stack.input(&tcp_packet(PHONE_ADDR, device(), 1000, 80, 41, SYN, b""), t);
        let out = drain(&mut stack);
        assert_eq!(out.len(), 1);
        let reply = &out[0];
        assert_eq!(&reply[8..24], &device().octets());
        assert_eq!(&reply[24..40], &PHONE_ADDR.octets());
        assert_eq!(reply[40 + 13], RST | ACK);
        assert_eq!(
            u32::from_be_bytes(reply[48..52].try_into().unwrap()),
            42,
            "acks the SYN"
        );
        assert_eq!(checksum(&device(), &PHONE_ADDR, PROTO_TCP, &reply[40..]), 0);
        assert_eq!(stack.connections(), 0);
        assert!(stack.poll(t).is_empty());
        assert!(drain(&mut stack).is_empty(), "nothing else happens");
    }

    #[test]
    fn other_ports_and_strays_are_reset_and_resets_ignored() {
        let t = Instant::now();
        let mut stack = PhoneStack::new(t);
        stack.set_devices(&[device()]);
        stack.input(&tcp_packet(PHONE_ADDR, device(), 1000, 443, 1, SYN, b""), t);
        stack.input(
            &tcp_packet(PHONE_ADDR, device(), 1001, 80, 1, ACK, b"hi"),
            t,
        );
        stack.input(&tcp_packet(PHONE_ADDR, device(), 1002, 80, 1, RST, b""), t);
        let out = drain(&mut stack);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0][40 + 13], RST | ACK);
        assert_eq!(
            out[1][40 + 13],
            RST,
            "an ACK gets a bare RST at its ack number"
        );
        assert_eq!(stack.connections(), 0);
    }

    #[test]
    fn foreign_and_odd_packets_are_dropped() {
        let t = Instant::now();
        let mut stack = PhoneStack::new(t);
        stack.set_devices(&[device()]);
        let outside: Ipv6Addr = "2001:db8::1".parse().unwrap();
        stack.input(&tcp_packet(PHONE_ADDR, outside, 1000, 80, 1, SYN, b""), t);
        let stranger: Ipv6Addr = "fdce:b51e:968f::9".parse().unwrap();
        stack.input(&tcp_packet(stranger, device(), 1000, 80, 1, SYN, b""), t);
        for next in [0, 43, 44, 50, 51, 59, 60, PROTO_ICMPV6] {
            stack.input(&other_packet(next, device(), 16), t);
        }
        let mut truncated = tcp_packet(PHONE_ADDR, device(), 1000, 80, 1, SYN, b"");
        truncated.pop();
        stack.input(&truncated, t);
        stack.input(&[0x40; 60], t);
        stack.input(&[], t);
        assert!(drain(&mut stack).is_empty());
    }

    #[test]
    fn udp_and_other_protocols_get_rate_limited_icmp() {
        let t = Instant::now();
        let mut stack = PhoneStack::new(t);
        stack.input(&other_packet(PROTO_UDP, device(), 8), t);
        stack.input(&other_packet(132, device(), 8), t);
        let out = drain(&mut stack);
        assert_eq!(out.len(), 2);
        assert_eq!(
            (out[0][6], out[0][40], out[0][41]),
            (PROTO_ICMPV6, 1, CODE_PORT_UNREACHABLE)
        );
        assert_eq!((out[1][40], out[1][41]), (1, CODE_ADMIN_PROHIBITED));
        assert_eq!(
            checksum(&device(), &PHONE_ADDR, PROTO_ICMPV6, &out[0][40..]),
            0
        );
        assert_eq!(
            &out[0][48..],
            &other_packet(PROTO_UDP, device(), 8)[..],
            "quotes the packet"
        );

        for _ in 0..50 {
            stack.input(&other_packet(PROTO_UDP, device(), 1200), t);
        }
        let out = drain(&mut stack);
        assert_eq!(out.len(), ICMP_ERRORS_PER_SEC as usize - 2);
        assert!(out.iter().all(|p| p.len() <= MTU));
        stack.input(
            &other_packet(PROTO_UDP, device(), 8),
            t + Duration::from_secs(1),
        );
        assert_eq!(drain(&mut stack).len(), 1, "a new second");
    }

    #[test]
    fn reserved_and_outside_devices_are_ignored() {
        let t = Instant::now();
        let mut stack = PhoneStack::new(t);
        stack.set_devices(&[
            PHONE_ADDR,
            STACK_ADDR,
            "2001:db8::1".parse().unwrap(),
            device(),
            device(),
        ]);
        assert_eq!(stack.devices, vec![device()]);
        stack.input(
            &tcp_packet(PHONE_ADDR, STACK_ADDR, 1000, 80, 1, SYN, b""),
            t,
        );
        assert_eq!(drain(&mut stack)[0][40 + 13], RST | ACK);
    }

    #[test]
    fn arbitrary_packets_never_panic() {
        let t = Instant::now();
        let mut stack = PhoneStack::new(t);
        stack.set_devices(&[device()]);
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let bases = [
            tcp_packet(PHONE_ADDR, device(), 1000, 80, 1, SYN, b""),
            tcp_packet(
                PHONE_ADDR,
                device(),
                1000,
                80,
                1,
                ACK,
                b"GET / HTTP/1.1\r\n\r\n",
            ),
            other_packet(PROTO_UDP, device(), 20),
        ];
        for round in 0..20_000u32 {
            let mut packet = bases[round as usize % bases.len()].clone();
            for _ in 0..(next() % 3) {
                let at = (next() as usize) % packet.len();
                packet[at] = next() as u8;
            }
            if next() % 4 == 0 {
                packet.truncate((next() as usize) % (packet.len() + 1));
            }
            let now = t + Duration::from_millis(u64::from(round));
            stack.input(&packet, now);
            let _ = stack.poll(now);
            drain(&mut stack);
        }
        assert!(stack.connections() <= MAX_CONNECTIONS);
    }
}
