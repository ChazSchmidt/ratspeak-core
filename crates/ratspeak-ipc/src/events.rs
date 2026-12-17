//! The protocol's own events. Every other event is the app contract's, in
//! `ratspeak_api::events`.

use serde::{Deserialize, Serialize};

use crate::ClientKind;

/// Snapshot: the attached clients, for the network app.
pub const CLIENTS_EVENT: &str = "host_clients";

/// One app in the [`CLIENTS_EVENT`] payload: attached now, or an app that
/// attached before (`attached` false) and goes offline with the network too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedClient {
    pub id: String,
    pub kind: ClientKind,
    pub app_version: String,
    pub visible: bool,
    /// Unix seconds; last seen for an app not attached.
    pub connected_at: u64,
    /// The app's display name, such as "Ratspeak".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "attached_by_default")]
    pub attached: bool,
}

fn attached_by_default() -> bool {
    true
}

/// Snapshot, to messenger clients only: whether any messenger window is on
/// screen. A resident alerts client posts only while none is.
pub const MESSENGER_VISIBLE_EVENT: &str = "messenger_visible";

/// The [`MESSENGER_VISIBLE_EVENT`] payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessengerVisible {
    pub visible: bool,
}
