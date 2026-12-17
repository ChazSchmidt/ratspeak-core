//! The tray's status line: the host's state, and once it runs, the network's
//! own word from `network_status`, as `RS.kit.netStatus.summary` words it in
//! the window and in Ratspeak (one vocabulary). The window
//! may never be built, so the tray words it here; a shared fixture
//! (`tests/dashboard/fixtures/net-status-words.json`) holds both to it.

use ratspeak_shell::HostState;
use serde_json::Value;

pub fn status_line(state: &HostState, network: Option<&Value>, now_secs: f64) -> String {
    match state {
        HostState::Absent | HostState::Ready { offline: true, .. } => "Network is off".into(),
        HostState::Connecting => "Connecting…".into(),
        HostState::Starting { .. } => "Network starting…".into(),
        HostState::Switching { .. } => "Switching identity…".into(),
        HostState::VersionMismatch { .. } => "Network needs an update".into(),
        HostState::Ready { identity, .. } if identity.locked => "Identity locked".into(),
        HostState::Ready { .. } => network.map_or_else(
            || "Connecting…".into(),
            |status| network_word(status, now_secs),
        ),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Off,
    Up,
    Pending,
    Paused,
    Trouble,
}

fn items<'a>(status: &'a Value, kind: &str) -> &'a [Value] {
    status["ways"]
        .as_array()
        .and_then(|ways| ways.iter().find(|way| way["kind"] == kind))
        .and_then(|way| way["items"].as_array())
        .map_or(&[], Vec::as_slice)
}

fn item_state(item: &Value) -> Way {
    let state = item["state"].as_str().unwrap_or("off");
    let set = |key: &str| item[key].as_str().is_some_and(|text| !text.is_empty());
    let troubled = set("trouble_code") || set("trouble");
    match state {
        "up" => Way::Up,
        "paused" => Way::Paused,
        "off" => Way::Off,
        _ if troubled => Way::Trouble,
        _ => Way::Pending,
    }
}

fn way_state(kind: &str, items: &[Value], status: &Value) -> Way {
    let states: Vec<Way> = items.iter().map(item_state).collect();
    let count = |want: Way| states.iter().filter(|state| **state == want).count();
    let on = states.iter().filter(|state| **state != Way::Off).count();
    let state = if on == 0 {
        Way::Off
    } else if count(Way::Up) > 0 {
        Way::Up
    } else if count(Way::Paused) == on {
        Way::Paused
    } else if count(Way::Trouble) > 0 && count(Way::Pending) == 0 {
        Way::Trouble
    } else {
        Way::Pending
    };
    match kind {
        "ble" => {
            let ble = &status["ble"];
            let trouble = ble["state"] == "bluetooth_off"
                || ble["permission"] == "needed"
                || ble["state"] == "permission_needed";
            if on == 0 && ble["on"] != true {
                Way::Off
            } else if ble["paused"] == true || state == Way::Paused {
                Way::Paused
            } else if trouble {
                Way::Trouble
            } else if ble["peer_count"].as_u64().unwrap_or(0) > 0 {
                Way::Up
            } else {
                Way::Pending
            }
        }
        "local" if on > 0 => {
            let peers: u64 = items.iter().filter_map(|item| item["peers"].as_u64()).sum();
            let troubled = states.contains(&Way::Trouble);
            if state == Way::Paused {
                Way::Paused
            } else if troubled && peers == 0 {
                Way::Trouble
            } else if peers > 0 {
                Way::Up
            } else {
                Way::Pending
            }
        }
        _ => state,
    }
}

/// The kit's `summary(model).word` for a `network_status` payload.
pub fn network_word(status: &Value, now_secs: f64) -> String {
    let ble = &status["ble"];
    let ways: Vec<(&str, Way)> = ["tcp", "ble", "local", "lora"]
        .into_iter()
        .filter(|kind| {
            let present = !items(status, kind).is_empty();
            match *kind {
                "ble" => ble["available"] == true || ble["on"] == true,
                "local" => status["local"]["available"] != false || present,
                _ => present,
            }
        })
        .map(|kind| (kind, way_state(kind, items(status, kind), status)))
        .collect();
    let up: Vec<&str> = ways
        .iter()
        .filter(|(_, state)| *state == Way::Up)
        .map(|(kind, _)| *kind)
        .collect();
    let server_or_radio = !items(status, "tcp").is_empty() || !items(status, "lora").is_empty();
    if !server_or_radio && up.is_empty() && status["paused_all"] != true {
        return "Not connected".into();
    }
    if status["paused_all"] == true {
        return "Paused".into();
    }
    if up == ["ble"] {
        let duration = ble["duration"].as_f64().unwrap_or(0.0);
        if duration > 0.0 {
            let left = ble["expires_at"]
                .as_f64()
                .filter(|at| *at > 0.0)
                .map_or(0.0, |at| ((at - now_secs).max(0.0) / 60.0).round().max(1.0));
            return format!("Bluetooth · {left} min");
        }
        return "Bluetooth only".into();
    }
    if !up.is_empty() {
        return "Online".into();
    }
    let on: Vec<Way> = ways
        .iter()
        .map(|(_, state)| *state)
        .filter(|state| *state != Way::Off)
        .collect();
    // Bluetooth Peer and Local Network that hear nobody yet are looking, not starting.
    let looking_only = ways
        .iter()
        .filter(|(_, state)| *state == Way::Pending)
        .all(|(kind, _)| matches!(*kind, "ble" | "local"));
    // Bluetooth Peer alone, waiting for the phone's permission.
    let mut on_ways = ways.iter().filter(|(_, state)| *state != Way::Off);
    let permission_only = matches!(
        (on_ways.next(), on_ways.next()),
        (Some(("ble", Way::Trouble)), None)
    ) && ble["state"] != "bluetooth_off"
        && (ble["permission"] == "needed" || ble["state"] == "permission_needed");
    if on.is_empty() {
        "Offline".into()
    } else if on.contains(&Way::Pending) && looking_only {
        "Looking nearby…".into()
    } else if on.contains(&Way::Pending) {
        "Connecting…".into()
    } else if permission_only {
        "Needs permission".into()
    } else {
        "Offline".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_tray_words_the_network_as_the_kit_does() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tests/dashboard/fixtures/net-status-words.json");
        let cases: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(cases.len() >= 10);
        for case in cases {
            let now = case["now_ms"].as_f64().unwrap() / 1000.0;
            let word = if case["absent"] == true {
                status_line(&HostState::Absent, None, now)
            } else {
                network_word(&case["status"], now)
            };
            assert_eq!(word, case["word"].as_str().unwrap(), "{}", case["name"]);
        }
    }

    #[test]
    fn the_host_state_speaks_until_the_network_does() {
        let ready = |locked| HostState::Ready {
            host_version: "0.2.0".into(),
            identity: ratspeak_ipc_client::IdentityState {
                locked,
                active: None,
            },
            offline: false,
        };
        let online = json!({ "ways": [{ "kind": "tcp", "items": [{ "state": "up" }] }] });
        assert_eq!(status_line(&ready(false), None, 0.0), "Connecting…");
        assert_eq!(status_line(&ready(false), Some(&online), 0.0), "Online");
        assert_eq!(
            status_line(&ready(true), Some(&online), 0.0),
            "Identity locked"
        );
        assert_eq!(
            status_line(&HostState::Absent, Some(&online), 0.0),
            "Network is off"
        );
    }
}
