//! Every bound the bridge enforces, in one place.

use core::time::Duration;

/// Largest HTTP request, head and terminator (and a form's body) included: one `/page` request.
pub const MAX_REQUEST: usize = 8 * 1024;
/// Largest form body a page action may carry.
pub const MAX_FORM_BODY: usize = 1024;
/// Page actions one phone may take in [`ACTION_WINDOW_SECS`].
pub const MAX_ACTIONS: usize = 10;
pub const ACTION_WINDOW_SECS: u64 = 60;
/// A page form's token: 128 bits.
pub const FORM_TOKEN_LEN: usize = 16;
/// Largest HTTP response one `/page` reply carries; also the phone's
/// `RequestOptions::max_response_size`.
pub const MAX_RESPONSE: usize = 512 * 1024;
/// Most header lines a request head may have.
pub const MAX_HEADERS: usize = 32;
/// Largest encoded `/pair` or `/login` message, request or reply.
pub const MAX_CONTROL_MESSAGE: usize = 256;
/// Largest phone name in a `/pair` request, in UTF-8 bytes.
pub const MAX_PHONE_NAME: usize = 32;
/// Largest device name in a `/pair` reply, in UTF-8 bytes.
pub const MAX_DEVICE_NAME: usize = 64;
/// Largest error code string on the wire.
pub const MAX_ERROR_CODE: usize = 16;

/// Pairing secret length: 80 bits.
pub const SECRET_LEN: usize = 10;
/// How long a pairing window accepts phones unless opened for longer.
pub const PAIRING_WINDOW_SECS: u64 = 5 * 60;
/// The longest pairing window: 30 days, for an unattended host.
pub const MAX_PAIRING_WINDOW_SECS: u64 = 30 * 24 * 60 * 60;
/// Phones one pairing window remembers; the oldest answered one goes first.
pub const MAX_WINDOW_PHONES: usize = 64;

/// Login code length: 128 bits.
pub const LOGIN_CODE_LEN: usize = 16;
/// How long a login code lasts.
pub const LOGIN_CODE_TTL_SECS: u64 = 60;
/// Unredeemed login codes held at once; the oldest goes first.
pub const MAX_LOGIN_CODES: usize = 16;

/// Session token length: 256 bits.
pub const SESSION_TOKEN_LEN: usize = 32;
/// A session ends this long after the login, however active.
pub const SESSION_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;
/// A session ends after this long unused.
pub const SESSION_IDLE_SECS: u64 = 12 * 60 * 60;
/// Sessions one phone holds; a new login ends its oldest beyond this.
pub const MAX_SESSIONS_PER_PHONE: usize = 8;
/// Sessions a computer holds across all phones.
pub const MAX_SESSIONS: usize = 256;

/// Paired devices the phone stack routes to.
pub const MAX_DEVICES: usize = 64;
/// Concurrent TCP connections in the phone stack.
pub const MAX_CONNECTIONS: usize = 8;
/// From the SYN to the response; a connection still waiting then is reset.
pub const CONNECTION_BUDGET: Duration = Duration::from_secs(20);
/// From the response to the closed connection; a slower drain is reset.
pub const DRAIN_BUDGET: Duration = Duration::from_secs(20);
/// The tunnel's MTU.
pub const MTU: usize = 1280;
/// TCP MSS on that MTU (IPv6 and TCP headers without options).
pub const MSS: usize = MTU - 40 - 20;
/// Per-connection receive buffer.
pub const RX_BUFFER: usize = 16 * 1024;
/// Per-connection transmit buffer.
pub const TX_BUFFER: usize = 16 * 1024;
/// All the phone stack holds: socket buffers, request heads, unsent responses and queued
/// packets.
pub const MEMORY_BUDGET: usize = 1024 * 1024;
/// Packets queued in either direction between the tunnel and the stack.
pub const PACKET_QUEUE: usize = 256;
/// ICMPv6 errors sent per second, across every kind.
pub const ICMP_ERRORS_PER_SEC: u32 = 10;
