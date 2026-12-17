use super::*;

#[test]
fn stored_settings_round_trip_and_tolerate_garbage() {
    let phone = PhoneId([7; 16]);
    let bridge = Bridge::from_stored(Some("not json"));
    assert_eq!(bridge.lock().stored, Stored::default());
    {
        let mut inner = bridge.lock();
        inner.stored.share = true;
        add_phone(&mut inner.stored, phone, "Ada’s iPhone".into(), 10);
        add_phone(&mut inner.stored, phone, "Ada’s iPhone".into(), 11);
        inner.stored.window = Some(StoredWindow {
            secret: hex::encode([0xaa; 10]),
            expires_at: now() + 600,
            approve_automatically: true,
        });
    }
    let json = serde_json::to_string(&bridge.lock().stored).unwrap();
    let restored = Bridge::from_stored(Some(&json));
    let inner = restored.lock();
    assert!(inner.stored.share);
    assert_eq!(inner.stored.phones.len(), 1, "pairing again replaces");
    let window = inner
        .window
        .as_ref()
        .expect("an open window outlives a restart");
    assert!(window.approves_automatically());
    assert_eq!(window.secret(), &[0xaa; 10]);
}

#[test]
fn the_bridge_identity_is_its_own_file_beside_the_others() {
    let root = tempfile::tempdir().unwrap();
    let path = identity_path(root.path());
    assert!(path.ends_with("storage/identities/bridge"));
    let first = load_or_create_identity(&path).unwrap();
    let again = load_or_create_identity(&path).unwrap();
    assert_eq!(first.hash, again.hash);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::write(&path, b"short").unwrap();
    assert!(
        load_or_create_identity(&path).is_err(),
        "a damaged identity is never replaced silently"
    );
}

#[test]
fn names_are_trimmed_cut_on_a_character_and_never_empty() {
    assert_eq!(truncate("ééé", 5), "éé");
    assert_eq!(clean_name("  Studio  ", 64).unwrap(), "Studio");
    assert!(clean_name(" \n", 64).is_err());
    assert_eq!(phone_name(None), "iPhone");
    assert_eq!(phone_name(Some("\u{7}")), "iPhone");
    let name = device_name();
    assert!(!name.is_empty() && name.len() <= MAX_DEVICE_NAME && !name.contains('.'));
    assert_eq!(parse_hash(&"ab".repeat(16)), Some([0xab; 16]));
    assert_eq!(parse_hash(&"AB".repeat(16)), None);
    assert_eq!(parse_hash("ab"), None);
}

mod page {
    use ratspeak_api::network::{NetworkWay, WayItem, WayKind, WayState};
    use ratspeak_bridge::page::{Action, InterfaceKind, InterfaceState, Notice};
    use rns_transport::messages::{InterfaceIdentity, InterfaceStatRpcEntry};

    use super::super::serve::{PageView, connections, decide, page_id};
    use super::super::{HostAction, PageSnapshot};

    const KEY: [u8; 16] = [9; 16];

    fn item(id: &str, iface_type: &str, state: WayState) -> WayItem {
        WayItem {
            id: id.into(),
            iface_type: iface_type.into(),
            name: id.into(),
            public_server_id: None,
            state,
            trouble_code: None,
            trouble: None,
            battery: None,
            peers: None,
        }
    }

    fn row(id: u64, name: &str, class: &str, parent: Option<u64>) -> InterfaceStatRpcEntry {
        let mut row = InterfaceStatRpcEntry::default();
        row.id = id;
        row.name = name.into();
        row.rx_bytes = id * 1000;
        row.tx_bytes = id * 100;
        row.online = true;
        row.parent_id = parent;
        row.identity = Some(InterfaceIdentity::new(name, name, class));
        row
    }

    /// A computer with Diamond (a public server under its own config name), a hosted server
    /// with two spawned clients, Local Network with a peer, and Bluetooth Peer.
    fn computer() -> (PageSnapshot, Vec<InterfaceStatRpcEntry>) {
        let mut diamond = item("Ratspeak Diamond", "tcp_client", WayState::Up);
        diamond.public_server_id = Some("ratspeak-diamond".into());
        let mut snapshot = PageSnapshot::default();
        snapshot.status.ways = vec![
            NetworkWay {
                kind: WayKind::Tcp,
                items: vec![diamond, item("Home hub", "tcp_client", WayState::Paused)],
            },
            NetworkWay {
                kind: WayKind::Ble,
                items: vec![item("Bluetooth Peer", "ble_peer", WayState::Up)],
            },
            NetworkWay {
                kind: WayKind::Local,
                items: vec![item("Default Interface", "auto", WayState::Up)],
            },
        ];
        snapshot.status.local.available = true;
        snapshot.status.ble.available = true;
        snapshot.status.ble.on = true;
        snapshot.servers = vec![item("Loopback", "tcp_server", WayState::Up)];
        let stats = vec![
            row(1, "Ratspeak Diamond", "TCPClientInterface", None),
            row(2, "Loopback", "TCPServerInterface", None),
            row(3, "Client on Loopback", "TCPClientInterface", Some(2)),
            row(4, "Client on Loopback", "TCPClientInterface", Some(2)),
            row(5, "Default Interface", "AutoInterface", None),
            row(
                6,
                "AutoInterfacePeer[en0/fe80::1]",
                "AutoInterfacePeer",
                Some(5),
            ),
            row(7, "BLE Mesh", "BlePeerInterface", None),
        ];
        (snapshot, stats)
    }

    fn view(attached: Option<u64>) -> PageView {
        let (snapshot, stats) = computer();
        let names = |id: &str| (id == "ratspeak-diamond").then_some("Diamond");
        let found = connections(&snapshot, &stats, attached, &KEY, &names);
        PageView {
            facts: ratspeak_bridge::page::DeviceFacts {
                interfaces: found.interfaces,
                local_network: found.local_network,
                bluetooth_peer: found.bluetooth_peer,
                phone_kind: found.phone_kind,
                ..Default::default()
            },
            targets: found.targets,
            link_known: attached.is_some_and(|id| stats.iter().any(|row| row.id == id)),
        }
    }

    fn id(iface_type: &str, name: &str) -> String {
        page_id(&KEY, iface_type, name)
    }

    #[test]
    fn the_page_lists_connections_as_the_network_tab_does() {
        let view = view(Some(3));
        let rows: Vec<_> = view
            .facts
            .interfaces
            .iter()
            .map(|row| (row.name.as_str(), row.kind, row.state, row.phone_uses))
            .collect();
        assert_eq!(
            rows,
            vec![
                (
                    "Diamond",
                    InterfaceKind::Internet,
                    InterfaceState::Up,
                    false
                ),
                (
                    "Home hub",
                    InterfaceKind::Internet,
                    InterfaceState::Paused,
                    false
                ),
                (
                    "Bluetooth Peer",
                    InterfaceKind::Bluetooth,
                    InterfaceState::Up,
                    false
                ),
                (
                    "Default Interface",
                    InterfaceKind::LocalNetwork,
                    InterfaceState::Up,
                    false
                ),
                // One row for the server, never its clients: the phone came in on one of them.
                ("Loopback", InterfaceKind::Server, InterfaceState::Up, true),
            ]
        );
        let loopback = &view.facts.interfaces[4];
        assert_eq!(
            (loopback.rx, loopback.tx),
            (2000, 200),
            "the server's own counters"
        );
        assert_eq!(
            view.facts.interfaces[2].rx, 7000,
            "Bluetooth Peer's row under either name"
        );
        assert_eq!(view.facts.phone_kind, Some(InterfaceKind::Server));
        assert_eq!(
            (view.facts.local_network, view.facts.bluetooth_peer),
            (Some(true), Some(true))
        );
        let ids: Vec<_> = view
            .facts
            .interfaces
            .iter()
            .map(|row| row.id.clone())
            .collect();
        assert!(ids.iter().all(|id| id.len() == 12 && !id.contains("oop")));
        assert_eq!(ids[4], id("tcp_server", "Loopback"));
        assert_ne!(page_id(&[1; 16], "tcp_server", "Loopback"), ids[4], "keyed");
    }

    #[test]
    fn nothing_on_the_page_cuts_the_phones_own_connection() {
        let loopback = id("tcp_server", "Loopback");
        let diamond = id("tcp_client", "Ratspeak Diamond");
        let home = id("tcp_client", "Home hub");
        // On a hosted server's spawned client: the server is the phone's.
        let on_server = view(Some(4));
        assert_eq!(
            decide(&Action::Pause(loopback.clone()), &on_server),
            Err(Notice::OwnConnection)
        );
        assert_eq!(
            decide(&Action::Reconnect(loopback.clone()), &on_server),
            Err(Notice::OwnConnection)
        );
        assert_eq!(
            decide(&Action::Pause(diamond.clone()), &on_server),
            Ok(HostAction::Pause {
                name: "Ratspeak Diamond".into(),
                iface_type: "tcp_client".into()
            }),
            "the config name, not the shown one"
        );
        assert_eq!(
            decide(&Action::Resume(home.clone()), &on_server),
            Ok(HostAction::Resume {
                name: "Home hub".into(),
                iface_type: "tcp_client".into()
            })
        );
        assert_eq!(
            decide(&Action::Resume(diamond.clone()), &on_server),
            Err(Notice::Stale)
        );
        assert_eq!(
            decide(&Action::Pause(home.clone()), &on_server),
            Err(Notice::Stale)
        );
        assert_eq!(
            decide(&Action::Pause("0123456789ab".into()), &on_server),
            Err(Notice::Stale)
        );
        assert_eq!(
            decide(&Action::LocalNetwork(false), &on_server),
            Ok(HostAction::LocalNetwork(false))
        );
        // On a Local Network peer: Local Network stays on.
        let on_local = view(Some(6));
        assert_eq!(on_local.facts.phone_kind, Some(InterfaceKind::LocalNetwork));
        assert_eq!(
            decide(&Action::LocalNetwork(false), &on_local),
            Err(Notice::OwnConnection)
        );
        assert_eq!(
            decide(&Action::LocalNetwork(true), &on_local),
            Ok(HostAction::LocalNetwork(true))
        );
        assert_eq!(
            decide(&Action::Pause(id("auto", "Default Interface")), &on_local),
            Err(Notice::Stale),
            "Local Network has its switch, not per-row buttons"
        );
        // On Bluetooth Peer, and on Diamond directly.
        assert_eq!(
            decide(&Action::BluetoothPeer(false), &view(Some(7))),
            Err(Notice::OwnConnection)
        );
        assert_eq!(
            decide(&Action::Pause(diamond.clone()), &view(Some(1))),
            Err(Notice::OwnConnection)
        );
        // The Link's interface unknown: nothing that could cut it.
        let unknown = view(None);
        assert_eq!(decide(&Action::Pause(diamond), &unknown), Err(Notice::Busy));
        assert_eq!(
            decide(&Action::BluetoothPeer(false), &unknown),
            Err(Notice::Busy)
        );
        assert_eq!(
            decide(&Action::Announce, &unknown),
            Ok(HostAction::Announce)
        );
        assert_eq!(
            decide(&Action::RestartNetwork, &unknown),
            Ok(HostAction::RestartNetwork)
        );
    }
}
