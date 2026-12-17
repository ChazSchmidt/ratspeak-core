//! Narrow native-mobile control surface.
//!
//! Platform code owns OS lifecycle objects (Android GATT/service state), while
//! Rust remains the authority for protocol/runtime generations. The default
//! implementation is inert so headless and non-mobile builds have no ambient
//! native dependency.

#[derive(Clone)]
pub struct NativeBleRnodeRequest {
    pub address: String,
    pub tcp_port: u16,
    pub activity_operation: String,
    pub native_generation: u64,
    pub name: String,
    pub port: String,
    pub frequency: u64,
    pub bandwidth: u64,
    pub spreading_factor: u8,
    pub coding_rate: u8,
    pub tx_power: i8,
    pub mode: Option<String>,
    pub mode_value: u8,
    pub airtime_limit_short: Option<f64>,
    pub airtime_limit_long: Option<f64>,
    pub id_interval: Option<u64>,
    pub id_callsign: Option<String>,
    pub saved_startup: bool,
}

pub enum NativeBleRnodeDisconnect<'a> {
    Current,
    ExactOperation(&'a str),
    /// Only the operation that owns this radio address.
    Address(&'a str),
}

pub trait MobilePlatformBridge: Send + Sync {
    fn start_or_replace_ble_rnode(&self, _request: NativeBleRnodeRequest) -> bool {
        false
    }

    fn disconnect_ble_rnode(&self, _owner: NativeBleRnodeDisconnect<'_>) -> bool {
        false
    }

    /// Hand a PIN typed in the network app to the exact operation that asked.
    fn submit_ble_rnode_pin(
        &self,
        _activity_operation: &str,
        _generation: u64,
        _pin: &str,
    ) -> bool {
        false
    }

    /// Apply the Android-only policy for recovering an unexpected BLE RNode
    /// transport loss. Explicit Pause/Resume remains owned by the interface
    /// lifecycle and is never inferred from this preference.
    fn set_android_ble_rnode_auto_resume(&self, _enabled: bool) -> bool {
        false
    }

    fn request_android_usb_permission(
        &self,
        _vendor_id: u16,
        _product_id: u16,
        _serial_number: Option<&str>,
    ) -> bool {
        false
    }

    fn request_android_usb_permission_legacy(&self, _device_name: &str) -> bool {
        false
    }

    /// Attached USB devices as the platform lists them; `None` when it cannot.
    fn android_usb_devices(&self) -> Option<Vec<ratspeak_api::interfaces::AndroidUsbDevice>> {
        None
    }

    /// Asks for one attached device; the answer arrives as an event.
    fn request_android_usb_device_permission(&self, _device_name: &str) -> bool {
        false
    }

    fn replay_platform_state(&self) {}

    /// A window came on screen: refresh what the platform may have missed
    /// while none was (USB inventory, network, a paused radio's resume).
    fn on_ui_visible(&self) {}
    /// Whether Local Network (an AutoInterface) runs. Android holds its Wi-Fi
    /// multicast lock only then.
    fn set_android_local_network_active(&self, _active: bool) {}

    /// Remove native pending shared text for one deleted identity, or all text
    /// on factory reset. Called on a blocking worker while the caller retains
    /// the identity lifecycle lock. Android must install its storage adapter;
    /// other platforms have no inbound text-share store.
    fn forget_shared_text_drafts(&self, _identity: Option<&str>) -> Result<(), String> {
        #[cfg(target_os = "android")]
        return Err("Shared drafts cleanup is unavailable. Restart Ratspeak.".into());
        #[cfg(not(target_os = "android"))]
        Ok(())
    }
}

pub struct NoopMobilePlatformBridge;

impl MobilePlatformBridge for NoopMobilePlatformBridge {}
