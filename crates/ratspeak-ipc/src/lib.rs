//! Contract between the Ratspeak Core host and its clients: the messenger,
//! the network app, the browser and the CLI. Transport-agnostic; the same
//! frames travel over a Unix socket, a named pipe or an in-process channel.

pub mod codes;
pub mod endpoint;
pub mod events;
mod frame;
mod message;
pub mod owner;
mod ring;
#[cfg(feature = "transport")]
pub mod transport;
mod version;
#[cfg(windows)]
mod windows_user;

pub use endpoint::{
    CORE_IDENTIFIER, DATA_IDENTIFIER, Endpoint, EndpointTooLong, OWNER_LOCK_FILE, core_app_dir,
    default_data_root, host_running,
};
pub use frame::{Frame, FrameDecoder, FrameError, MAX_FRAME_LEN};
pub use message::{
    ALERTS_ONLY, ClientKind, ClientMessage, Cursor, ErrorBody, EventEnvelope, HostMessage,
    IdentityState, ResyncReason, Update, scrub,
};
pub use ratspeak_api::{API_VERSION, ApiRange, ApiVersion};
pub use ring::{EventClass, ReplayRing};
pub use version::{PROTOCOL, ProtocolVersion, check_api, negotiate};
