//! Error codes. Forwarded command errors keep their existing `AppError` codes;
//! these are the protocol's own.

pub const VERSION_MISMATCH: &str = "version_mismatch";
/// The host has no such command; clients mark it as needing a host update.
pub const UNKNOWN_COMMAND: &str = "unknown_command";
/// A stale identity generation or a state change raced the call; resync.
pub const CONFLICT: &str = "conflict";
/// The host is starting.
pub const NOT_READY: &str = "not_ready";
/// The active identity is locked; its data waits for the unlock.
pub const LOCKED: &str = "locked";
pub const BUSY: &str = "busy";
pub const BAD_REQUEST: &str = "bad_request";
pub const UNAUTHORIZED: &str = "unauthorized";
pub const FORBIDDEN: &str = "forbidden";
pub const NOT_FOUND: &str = "not_found";
pub const INTERNAL: &str = "internal_error";
/// The offline host cannot do this while Ratspeak Core is off (API 1.1).
pub const CORE_OFF: &str = "core_off";
/// Set by clients when the host is gone; never sent by the host.
pub const HOST_UNAVAILABLE: &str = "host_unavailable";
