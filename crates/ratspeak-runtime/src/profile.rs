//! What a host may run where it runs, chosen when the host starts. In
//! Ratspeak Core's iOS packet tunnel the host may listen for no one and
//! host no service for others (TN3120), cannot use the microphone (calls and
//! memos go through an app's attached device, as on Android), keeps no file
//! log, and has about 50 MiB, so Activity there waits for the user to start it
//! and never runs at High detail. Standalone Ratspeak's own host goes without
//! all of that and without Local Network, Bluetooth, radios and Activity too:
//! those are Ratspeak Core's. It still prepares photos, which run in the app's
//! own memory. Everywhere else a host runs whatever its build has.

/// Where a host runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Full,
    PacketTunnel,
    /// Inside the messenger, while Ratspeak Core is not installed.
    Embedded,
    /// Storage only, while Ratspeak Core is off: no runtime, and sends wait
    /// in the outbox for a full host.
    Offline,
}

/// What a host may go without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    /// TCP and Backbone servers.
    ServerInterfaces,
    /// The shared-instance listener other Reticulum programs attach to.
    SharedInstance,
    PropagationHosting,
    Transport,
    ImageReencoding,
    FirmwareTransfers,
    /// Activity's High detail (the Trace capture profile).
    ActivityTrace,
    BlePeer,
    /// AutoInterface.
    LocalNetwork,
    /// Bluetooth radios: scanning and connecting.
    Bluetooth,
    /// RNode and other radio interfaces.
    RNode,
    /// Activity capture at any detail.
    Activity,
    /// Sharing this device's page with paired phones: computers only.
    BridgeServe,
    /// Opening paired devices' pages: the iPhone and iPad tunnel only.
    BridgeClient,
}

impl Feature {
    pub const ALL: [Self; 14] = [
        Self::ServerInterfaces,
        Self::SharedInstance,
        Self::PropagationHosting,
        Self::Transport,
        Self::ImageReencoding,
        Self::FirmwareTransfers,
        Self::ActivityTrace,
        Self::BlePeer,
        Self::LocalNetwork,
        Self::Bluetooth,
        Self::RNode,
        Self::Activity,
        Self::BridgeServe,
        Self::BridgeClient,
    ];

    /// What the packet tunnel does without.
    const fn tunnel_excludes(self) -> bool {
        !matches!(
            self,
            Self::BlePeer | Self::LocalNetwork | Self::Bluetooth | Self::RNode | Self::Activity
        )
    }

    /// What a request the packet tunnel refuses is told.
    pub const fn unavailable(self) -> &'static str {
        match self {
            Self::ServerInterfaces => "Ratspeak Core on iPhone and iPad cannot host a server",
            Self::SharedInstance => {
                "Ratspeak Core on iPhone and iPad cannot share its instance with other programs"
            }
            Self::PropagationHosting => {
                "Ratspeak Core on iPhone and iPad cannot host an Offline Inbox"
            }
            Self::Transport => "Ratspeak Core on iPhone and iPad cannot route for others",
            Self::ImageReencoding => "Images are sent as they are on iPhone and iPad",
            Self::FirmwareTransfers => "Update this radio from Ratspeak Core on a computer",
            Self::ActivityTrace => "High detail is not available on iPhone and iPad",
            Self::BlePeer | Self::LocalNetwork | Self::Bluetooth | Self::RNode | Self::Activity => {
                EMBEDDED_UNAVAILABLE
            }
            Self::BridgeServe => BRIDGE_SERVE_UNAVAILABLE,
            Self::BridgeClient => BRIDGE_CLIENT_UNAVAILABLE,
        }
    }
}

/// Phones open computers' pages; they never share their own.
const BRIDGE_SERVE_UNAVAILABLE: &str = "Share a device's page from Ratspeak Core on a computer";
const BRIDGE_CLIENT_UNAVAILABLE: &str =
    "Your devices' pages open from Ratspeak Core on iPhone and iPad";

/// What a request standalone Ratspeak's host refuses is told.
const EMBEDDED_UNAVAILABLE: &str = "This needs Ratspeak Core";

/// What a request the offline host refuses is told.
pub const OFFLINE_UNAVAILABLE: &str = "Turn on Ratspeak Core for this.";

impl Profile {
    /// A host's profile unless it is started with another: the packet tunnel
    /// on iOS, a full host elsewhere.
    pub const PLATFORM: Self = if cfg!(target_os = "ios") {
        Self::PacketTunnel
    } else {
        Self::Full
    };

    pub const fn allows(self, feature: Feature) -> bool {
        match (self, feature) {
            // An Android host is a phone too.
            (Self::Full, Feature::BridgeServe) => !cfg!(target_os = "android"),
            (Self::Full, Feature::BridgeClient) => false,
            (Self::PacketTunnel, Feature::BridgeServe) => false,
            (Self::PacketTunnel, Feature::BridgeClient) => true,
            (Self::Full, _) => true,
            (Self::PacketTunnel, _) => !feature.tunnel_excludes(),
            // Photos are prepared in storage work alone, Core off or not installed.
            (Self::Embedded | Self::Offline, Feature::ImageReencoding) => true,
            (Self::Embedded | Self::Offline, _) => false,
        }
    }

    /// `Err` with what to tell the user when this host may not run `feature`.
    pub const fn require(self, feature: Feature) -> Result<(), &'static str> {
        match (self, feature) {
            _ if self.allows(feature) => Ok(()),
            (Self::Offline, _) => Err(OFFLINE_UNAVAILABLE),
            (_, Feature::BridgeServe | Feature::BridgeClient) => Err(feature.unavailable()),
            (Self::Embedded, _) => Err(EMBEDDED_UNAVAILABLE),
            _ => Err(feature.unavailable()),
        }
    }

    /// Whether Activity starts with a runtime session before the user has
    /// chosen; their stored choice decides after that, where Activity runs.
    pub const fn activity_on_by_default(self) -> bool {
        matches!(self, Self::Full)
    }

    /// Serves storage alone and starts no runtime.
    pub const fn is_offline(self) -> bool {
        matches!(self, Self::Offline)
    }

    /// What a saved interface of `group` needs, when this host holds that
    /// group: it stays in the config, paused, and is never started here.
    pub fn holds(self, group: &str) -> Option<Feature> {
        let feature = match group {
            "tcp_server" | "backbone_server" => Feature::ServerInterfaces,
            "auto" => Feature::LocalNetwork,
            "rnode" => Feature::RNode,
            _ => return None,
        };
        (!self.allows(feature)).then_some(feature)
    }

    /// The interface groups (`rns_config::get_all_interfaces`) this host
    /// holds: Reticulum starts none of their saved interfaces.
    pub fn held_interfaces(self) -> Vec<&'static str> {
        let mut held = Vec::new();
        if !self.allows(Feature::ServerInterfaces) {
            held.extend(["tcp_server", "backbone_server"]);
        }
        if !self.allows(Feature::LocalNetwork) {
            held.push("auto");
        }
        if !self.allows(Feature::RNode) {
            held.push("rnode");
        }
        held
    }
}

impl Default for Profile {
    fn default() -> Self {
        Self::PLATFORM
    }
}

/// The saved interfaces `profile` cannot run, by name: Reticulum leaves them
/// out of the run, and the config keeps them as they were.
pub(crate) fn held_at_startup(profile: Profile, config_dir: &std::path::Path) -> Vec<String> {
    // The Bluetooth Peer switch starts a configured section itself, with
    // Core's event relay, so Reticulum never starts one on its own.
    let mut groups = profile.held_interfaces();
    groups.push("ble_peer");
    let held = held_names(&crate::rns_config::get_all_interfaces(config_dir), &groups);
    if !held.is_empty() {
        tracing::info!(
            count = held.len(),
            "holding interfaces this host cannot run"
        );
    }
    held
}

/// The enabled entries of `groups` ([`crate::rns_config::get_all_interfaces`]'s).
pub fn held_names(ifaces: &serde_json::Value, groups: &[&str]) -> Vec<String> {
    groups
        .iter()
        .filter_map(|group| ifaces[*group].as_array())
        .flatten()
        .filter(|entry| crate::rns_config::interface_entry_enabled(entry))
        .filter_map(|entry| entry.get("name").and_then(serde_json::Value::as_str))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_profile_runs_what_it_may() {
        for feature in Feature::ALL {
            if matches!(feature, Feature::BridgeServe | Feature::BridgeClient) {
                continue;
            }
            assert!(Profile::Full.allows(feature), "{feature:?}");
            assert_eq!(
                Profile::PacketTunnel.allows(feature),
                matches!(
                    feature,
                    Feature::BlePeer
                        | Feature::LocalNetwork
                        | Feature::Bluetooth
                        | Feature::RNode
                        | Feature::Activity
                ),
                "{feature:?}"
            );
            assert!(Profile::Full.require(feature).is_ok());
            if feature == Feature::ImageReencoding {
                assert!(Profile::Embedded.require(feature).is_ok());
            } else {
                assert!(!Profile::Embedded.allows(feature), "{feature:?}");
                assert_eq!(
                    Profile::Embedded.require(feature),
                    Err(EMBEDDED_UNAVAILABLE)
                );
            }
            assert!(!feature.unavailable().is_empty());
            if feature == Feature::ImageReencoding {
                assert!(Profile::Offline.require(feature).is_ok());
            } else {
                assert!(!Profile::Offline.allows(feature), "{feature:?}");
                assert_eq!(Profile::Offline.require(feature), Err(OFFLINE_UNAVAILABLE));
            }
        }
        assert_eq!(
            Profile::Offline.require(Feature::BridgeServe),
            Err(OFFLINE_UNAVAILABLE)
        );
        assert_eq!(
            Profile::PacketTunnel.require(Feature::Transport),
            Err(Feature::Transport.unavailable())
        );
    }

    #[test]
    fn computers_share_pages_and_only_the_tunnel_opens_them() {
        assert_eq!(
            Profile::Full.allows(Feature::BridgeServe),
            !cfg!(target_os = "android")
        );
        assert!(!Profile::PacketTunnel.allows(Feature::BridgeServe));
        assert!(!Profile::Embedded.allows(Feature::BridgeServe));
        assert!(Profile::PacketTunnel.allows(Feature::BridgeClient));
        assert!(!Profile::Full.allows(Feature::BridgeClient));
        assert!(!Profile::Embedded.allows(Feature::BridgeClient));
        for profile in [Profile::PacketTunnel, Profile::Embedded] {
            assert_eq!(
                profile.require(Feature::BridgeServe),
                Err(BRIDGE_SERVE_UNAVAILABLE)
            );
        }
        for profile in [Profile::Full, Profile::Embedded] {
            assert_eq!(
                profile.require(Feature::BridgeClient),
                Err(BRIDGE_CLIENT_UNAVAILABLE)
            );
        }
    }

    #[test]
    fn activity_is_on_by_default_only_on_a_full_host() {
        assert!(Profile::Full.activity_on_by_default());
        assert!(!Profile::PacketTunnel.activity_on_by_default());
        assert!(!Profile::Embedded.activity_on_by_default());
        assert!(!Profile::Offline.activity_on_by_default());
        assert!(Profile::Offline.is_offline() && !Profile::Embedded.is_offline());
    }

    #[test]
    fn saved_interfaces_a_profile_cannot_run_are_held_at_startup() {
        assert!(Profile::Full.held_interfaces().is_empty());
        assert_eq!(
            Profile::PacketTunnel.held_interfaces(),
            ["tcp_server", "backbone_server"]
        );
        assert_eq!(
            Profile::Embedded.held_interfaces(),
            ["tcp_server", "backbone_server", "auto", "rnode"]
        );
        for profile in [Profile::Full, Profile::PacketTunnel, Profile::Embedded] {
            for group in [
                "tcp_server",
                "backbone_server",
                "auto",
                "rnode",
                "tcp_client",
                "ble_rnode",
            ] {
                assert_eq!(
                    profile.holds(group).is_some(),
                    profile.held_interfaces().contains(&group),
                    "{profile:?} {group}"
                );
            }
        }
        assert_eq!(Profile::Embedded.holds("auto"), Some(Feature::LocalNetwork));
        assert_eq!(Profile::PacketTunnel.holds("auto"), None);
    }

    #[test]
    fn a_hosts_held_interfaces_are_named_from_the_config_and_it_is_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let config = "[reticulum]\n  share_instance = No\n\n[interfaces]\n\
            [[Ruby]]\n    type = TCPClientInterface\n    enabled = Yes\n    target_host = 127.0.0.1\n    target_port = 4242\n\
            [[Local]]\n    type = AutoInterface\n    enabled = Yes\n\
            [[Club radio]]\n    type = RNodeInterface\n    interface_enabled = True\n    port = /dev/ttyUSB0\n    frequency = 868000000\n    bandwidth = 125000\n    txpower = 7\n    spreadingfactor = 8\n    codingrate = 5\n\
            [[Old radio]]\n    type = RNodeInterface\n    enabled = No\n    port = /dev/ttyUSB1\n    frequency = 868000000\n    bandwidth = 125000\n    txpower = 7\n    spreadingfactor = 8\n    codingrate = 5\n\
            [[Home]]\n    type = TCPServerInterface\n    enabled = Yes\n    listen_ip = 0.0.0.0\n    listen_port = 4243\n\
            [[Pi Mesh]]\n    type = BLEPeerInterface\n    enabled = Yes\n";
        std::fs::write(dir.path().join("config"), config).unwrap();
        // Bluetooth Peer waits for its switch on every profile.
        assert_eq!(held_at_startup(Profile::Full, dir.path()), ["Pi Mesh"]);
        assert_eq!(
            held_at_startup(Profile::PacketTunnel, dir.path()),
            ["Home", "Pi Mesh"]
        );
        assert_eq!(
            held_at_startup(Profile::Embedded, dir.path()),
            ["Home", "Local", "Club radio", "Pi Mesh"]
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config")).unwrap(),
            config
        );
    }

    #[test]
    fn a_host_starts_as_the_packet_tunnel_only_on_ios() {
        assert_eq!(
            Profile::PLATFORM == Profile::PacketTunnel,
            cfg!(target_os = "ios")
        );
    }
}
