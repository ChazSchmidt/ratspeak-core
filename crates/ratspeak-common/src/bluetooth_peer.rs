//! Bluetooth Peer's identity in interface stats.

/// The interface class Bluetooth Peer reports in interface stats.
pub const BLE_PEER_CLASS: &str = "BLEPeerInterface";

/// Bluetooth Peer, by its class, whatever its section is called; the names
/// Core spawns it under cover a runtime older than that class.
pub fn is_ble_peer_interface(name: &str, class: Option<&str>) -> bool {
    class == Some(BLE_PEER_CLASS) || matches!(name, "Bluetooth Peer" | "BLE Mesh")
}
