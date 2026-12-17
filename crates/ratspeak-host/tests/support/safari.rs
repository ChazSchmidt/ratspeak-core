//! Safari inside the packet tunnel: a smoltcp TCP client at the phone's
//! address whose packets go through the host's `TunnelPort` as the tunnel's
//! would.

use std::collections::VecDeque;
use std::net::Ipv6Addr;
use std::time::{Duration, Instant};

use ratspeak_bridge::addr::{PHONE_ADDR, PREFIX_LEN};
use ratspeak_host::bridge::TunnelPort;
use smoltcp::iface::{Config, Interface, SocketSet};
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

/// One response from `to`, or what arrived before the connection ended.
pub struct Response {
    pub status: u16,
    pub head: String,
    pub body: String,
    /// The server reset the connection instead of closing it.
    pub reset: bool,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

/// Opens one connection to `to` port 80 through `port`, sends `head` and
/// reads until the server closes, within `within`.
pub async fn fetch(port: &TunnelPort, to: Ipv6Addr, head: &str, within: Duration) -> Response {
    let epoch = Instant::now();
    let stamp = |now: Instant| StackInstant::from_micros((now - epoch).as_micros() as i64);
    let mut pipe = Pipe::default();
    let mut iface = Interface::new(Config::new(HardwareAddress::Ip), &mut pipe, stamp(epoch));
    iface.update_ip_addrs(|addrs| {
        addrs
            .push(IpCidr::new(IpAddress::Ipv6(PHONE_ADDR), PREFIX_LEN))
            .unwrap();
    });
    let mut sockets = SocketSet::new(Vec::new());
    let mut socket = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0; 256 * 1024]),
        tcp::SocketBuffer::new(vec![0; 16 * 1024]),
    );
    socket
        .connect(iface.context(), (IpAddress::Ipv6(to), 80), 49_200)
        .unwrap();
    let handle = sockets.add(socket);
    let mut sent = 0;
    let mut received = Vec::new();
    let reset;
    let mut out = [0u8; 1280];
    let deadline = Instant::now() + within;
    loop {
        assert!(
            Instant::now() < deadline,
            "no response from {to} in {within:?}"
        );
        iface.poll(stamp(Instant::now()), &mut pipe, &mut sockets);
        while let Some(packet) = pipe.outbound.pop_front() {
            port.input(&packet);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        loop {
            let len = port.output(&mut out);
            if len == 0 {
                break;
            }
            pipe.inbound.push_back(out[..len].to_vec());
        }
        iface.poll(stamp(Instant::now()), &mut pipe, &mut sockets);
        let socket = sockets.get_mut::<tcp::Socket>(handle);
        if socket.may_send() && sent < head.len() {
            sent += socket.send_slice(&head.as_bytes()[sent..]).unwrap();
        }
        while socket.can_recv() {
            socket
                .recv(|data| {
                    received.extend_from_slice(data);
                    (data.len(), ())
                })
                .unwrap();
        }
        match socket.state() {
            tcp::State::CloseWait => socket.close(),
            tcp::State::Closed | tcp::State::TimeWait => {
                reset = socket.state() == tcp::State::Closed && received.is_empty();
                break;
            }
            _ => {}
        }
    }
    let text = String::from_utf8_lossy(&received).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    Response {
        status: head
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok())
            .unwrap_or(0),
        head: head.to_owned(),
        body: body.to_owned(),
        reset,
    }
}
