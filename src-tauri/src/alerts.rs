//! Ratspeak Core's own alerts: what needs the user while its window
//! is closed. A Linux Bluetooth RNode asking for its PIN, connections that
//! could not start, and a phone asking to pair with Share this device. A tap
//! opens the window where the user acts on it.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use ratspeak_ipc_client::api::events;
use ratspeak_ipc_client::EventEnvelope;
use ratspeak_shell::notifier::{NativeNotification, NativeNotificationKind, TauriNotifier};
use ratspeak_shell::Shell;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

const PASSKEY_ID: i32 = 1;
const CONNECTIONS_ID: i32 = 2;
const PERIPHERAL_ID: i32 = 3;
const LOCAL_NETWORK_ID: i32 = 4;
const PHONE_PAIRING_ID: i32 = 5;

const PASSKEY_ROUTE: &str = "network:passkey";
const CONNECTIONS_ROUTE: &str = "network:connections";
const PHONE_PAIRING_ROUTE: &str = "hosting:pair";

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Post(NativeNotification),
    Withdraw(i32),
}

/// The pairing that waits for its PIN, so a tap can reopen its prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingPasskey {
    device: String,
    attempt_id: u64,
}

/// What to post from each host event; shown or not by the window's visibility.
#[derive(Default)]
struct Rules {
    passkey: Option<PendingPasskey>,
    /// Problems already alerted in this host run, so a repeat stays quiet.
    alerted: HashSet<String>,
    /// The phone request alerted, until the window has no request waiting.
    phone_request: Option<String>,
}

impl Rules {
    fn on_event(&mut self, event: &EventEnvelope, visible: bool) -> Vec<Step> {
        if let Some(Ok(prompt)) =
            ratspeak_ipc_client::event_payload::<events::BleRNodePasskeyPrompt>(event)
        {
            self.passkey = Some(PendingPasskey {
                device: prompt.device.clone(),
                attempt_id: prompt.attempt_id,
            });
            // On screen, the page asks for the PIN itself.
            if visible {
                return Vec::new();
            }
            let device = if prompt.device.trim().is_empty() {
                "the RNode".to_string()
            } else {
                prompt.device
            };
            return vec![Step::Post(NativeNotification::new(
                NativeNotificationKind::Message,
                "Pair with RNode",
                format!("Enter the PIN shown on {device} to finish pairing."),
                PASSKEY_ROUTE,
                PASSKEY_ID,
            ))];
        }
        if let Some(Ok(request)) =
            ratspeak_ipc_client::event_payload::<events::BridgePairRequest>(event)
        {
            // On screen, Share this device shows the request itself.
            if visible || self.phone_request.as_deref() == Some(request.request_id.as_str()) {
                return Vec::new();
            }
            self.phone_request = Some(request.request_id);
            let name = if request.name.trim().is_empty() {
                "A phone".to_string()
            } else {
                request.name
            };
            return vec![Step::Post(NativeNotification::new(
                NativeNotificationKind::Message,
                format!("{name} wants to pair"),
                "Open Ratspeak Core to check the code and approve it.".to_string(),
                PHONE_PAIRING_ROUTE,
                PHONE_PAIRING_ID,
            ))];
        }
        if let Some(Ok(status)) = ratspeak_ipc_client::event_payload::<events::BridgeChanged>(event)
        {
            let waiting = status
                .pairing
                .and_then(|window| window.pending)
                .map(|pending| pending.request_id);
            if self.phone_request.is_some() && self.phone_request != waiting {
                self.phone_request = None;
                return vec![Step::Withdraw(PHONE_PAIRING_ID)];
            }
            return Vec::new();
        }
        if let Some(Ok(done)) =
            ratspeak_ipc_client::event_payload::<events::BleRNodePairingFinished>(event)
        {
            if self
                .passkey
                .as_ref()
                .is_some_and(|pending| pending.attempt_id == done.attempt_id)
            {
                self.passkey = None;
            }
            return vec![Step::Withdraw(PASSKEY_ID)];
        }
        if let Some(Ok(ownership)) =
            ratspeak_ipc_client::event_payload::<events::NetworkOwnership>(event)
        {
            let fresh = ownership
                .warnings
                .iter()
                .filter(|warning| {
                    self.alerted
                        .insert(format!("start:{}:{}", warning.interface, warning.message))
                })
                .collect::<Vec<_>>();
            if visible || fresh.is_empty() {
                return Vec::new();
            }
            let (title, body) = match fresh.as_slice() {
                [only] => (
                    format!("{} couldn't connect", only.interface),
                    format!("{}.", capitalized(&only.message)),
                ),
                many => (
                    format!("{} connections aren't working", many.len()),
                    "Open Ratspeak Core to see why.".to_string(),
                ),
            };
            return vec![Step::Post(NativeNotification::new(
                NativeNotificationKind::Message,
                title,
                body,
                CONNECTIONS_ROUTE,
                CONNECTIONS_ID,
            ))];
        }
        if let Some(Ok(unavailable)) =
            ratspeak_ipc_client::event_payload::<events::BlePeerPeripheralUnavailable>(event)
        {
            if !self.alerted.insert("peripheral".into()) || visible {
                return Vec::new();
            }
            return vec![Step::Post(NativeNotification::new(
                NativeNotificationKind::Message,
                "Nearby devices can't find this one",
                format!(
                    "{}. Bluetooth Peer still connects to devices it finds.",
                    sentence(&unavailable.reason)
                ),
                CONNECTIONS_ROUTE,
                PERIPHERAL_ID,
            ))];
        }
        if let Some(Ok(unavailable)) =
            ratspeak_ipc_client::event_payload::<events::AutoUnavailable>(event)
        {
            let key = format!("local:{}:{}", unavailable.interface, unavailable.nic);
            if !self.alerted.insert(key) || visible {
                return Vec::new();
            }
            let name = if unavailable.interface.trim().is_empty() {
                "Local Network"
            } else {
                unavailable.interface.as_str()
            };
            return vec![Step::Post(NativeNotification::new(
                NativeNotificationKind::Message,
                format!("{name} couldn't start"),
                "Check that Wi-Fi or Ethernet is on.".to_string(),
                CONNECTIONS_ROUTE,
                LOCAL_NETWORK_ID,
            ))];
        }
        Vec::new()
    }

    /// The page route a tapped alert opens. A PIN prompt reopens only while
    /// its pairing still waits.
    fn tap_route(&self, route: &str) -> Option<Value> {
        match route {
            PASSKEY_ROUTE => Some(match &self.passkey {
                Some(pending) => json!({
                    "view": "network",
                    "passkey": { "device": pending.device, "attempt_id": pending.attempt_id },
                }),
                None => json!({ "view": "network" }),
            }),
            CONNECTIONS_ROUTE => Some(json!({ "view": "network" })),
            PHONE_PAIRING_ROUTE => Some(json!({ "view": "hosting", "share": "pair" })),
            _ => None,
        }
    }
}

fn sentence(text: &str) -> String {
    let text = capitalized(text);
    if text.is_empty() {
        "Bluetooth can't advertise this device".to_string()
    } else {
        text
    }
}

/// A host message as the start of a sentence, without its own full stop.
fn capitalized(text: &str) -> String {
    let text = text.trim().trim_end_matches('.');
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub fn install(app: &AppHandle) {
    let notifier = Arc::new(TauriNotifier::new(app.clone()));
    let rules = Arc::new(Mutex::new(Rules::default()));
    {
        let rules = Arc::clone(&rules);
        notifier.on_tap(move |app, route| {
            let page_route = rules
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .tap_route(&route);
            match page_route {
                Some(page_route) => crate::tray::open_at(app, page_route),
                None => crate::show_main_window(app),
            }
        });
    }
    ratspeak_shell::observe(app, move |app, event| {
        let visible = app.state::<Shell>().link.is_visible();
        let steps = rules
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_event(event, visible);
        for step in steps {
            match step {
                Step::Post(alert) => notifier.notify(alert),
                Step::Withdraw(id) => notifier.withdraw(id),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(name: &str, payload: Value) -> EventEnvelope {
        serde_json::from_value(json!({
            "name": name, "payload": payload, "seq": 1, "epoch": "e", "igen": 1, "rgen": 1,
        }))
        .unwrap()
    }

    fn posted(steps: &[Step]) -> Vec<(String, String, Option<String>, Option<i32>)> {
        steps
            .iter()
            .filter_map(|step| match step {
                Step::Post(n) => Some((
                    n.title.clone(),
                    n.body.clone(),
                    n.thread_id.clone(),
                    n.notification_id,
                )),
                Step::Withdraw(_) => None,
            })
            .collect()
    }

    fn ownership(warnings: Value) -> EventEnvelope {
        event(
            "network_ownership",
            json!({
                "mode": "managed", "share": false, "endpoint": null, "configured": false,
                "credential_saved": false, "status": "ready", "error": null,
                "local_interfaces_allowed": true, "unix_supported": true,
                "startup_stage": "ready", "warnings": warnings,
            }),
        )
    }

    #[test]
    fn a_pin_request_alerts_only_off_screen_and_a_tap_reopens_its_prompt() {
        let mut rules = Rules::default();
        let prompt = event(
            "ble_rnode_passkey_prompt",
            json!({ "device": "RNode A1B2", "attempt_id": 4 }),
        );
        assert!(
            rules.on_event(&prompt, true).is_empty(),
            "the page asks itself"
        );
        let steps = rules.on_event(&prompt, false);
        assert_eq!(
            posted(&steps),
            [(
                "Pair with RNode".into(),
                "Enter the PIN shown on RNode A1B2 to finish pairing.".into(),
                Some(PASSKEY_ROUTE.into()),
                Some(PASSKEY_ID)
            )]
        );
        assert_eq!(
            rules.tap_route(PASSKEY_ROUTE),
            Some(
                json!({ "view": "network", "passkey": { "device": "RNode A1B2", "attempt_id": 4 } })
            )
        );

        let done = event(
            "ble_rnode_pairing_finished",
            json!({ "attempt_id": 4, "status": "paired" }),
        );
        assert_eq!(rules.on_event(&done, false), [Step::Withdraw(PASSKEY_ID)]);
        assert_eq!(
            rules.tap_route(PASSKEY_ROUTE),
            Some(json!({ "view": "network" })),
            "a finished pairing opens no stale prompt"
        );
    }

    #[test]
    fn an_older_pairing_finishing_keeps_the_newer_prompt() {
        let mut rules = Rules::default();
        rules.on_event(
            &event(
                "ble_rnode_passkey_prompt",
                json!({ "device": "B", "attempt_id": 7 }),
            ),
            false,
        );
        rules.on_event(
            &event(
                "ble_rnode_pairing_finished",
                json!({ "attempt_id": 6, "status": "aborted" }),
            ),
            false,
        );
        assert!(rules.tap_route(PASSKEY_ROUTE).unwrap()["passkey"].is_object());
    }

    #[test]
    fn connections_that_could_not_start_alert_once_each() {
        let mut rules = Rules::default();
        let one = ownership(json!([{ "interface": "Radio", "message": "Port busy" }]));
        assert_eq!(
            posted(&rules.on_event(&one, false)),
            [(
                "Radio couldn't connect".into(),
                "Port busy.".into(),
                Some(CONNECTIONS_ROUTE.into()),
                Some(CONNECTIONS_ID)
            )]
        );
        assert!(
            rules.on_event(&one, false).is_empty(),
            "a repeat stays quiet"
        );

        let two = ownership(json!([
            { "interface": "Radio", "message": "Port busy" },
            { "interface": "Serial", "message": "No device" },
            { "interface": "KISS", "message": "No device" },
        ]));
        assert_eq!(
            posted(&rules.on_event(&two, false))[0].0,
            "2 connections aren't working"
        );
        assert_eq!(
            rules.tap_route(CONNECTIONS_ROUTE),
            Some(json!({ "view": "network" }))
        );

        let mut on_screen = Rules::default();
        assert!(on_screen.on_event(&one, true).is_empty());
        assert!(
            on_screen.on_event(&one, false).is_empty(),
            "seen on screen counts"
        );
    }

    fn bridge_status(pending: Option<&str>) -> EventEnvelope {
        event(
            "bridge_changed",
            json!({
                "serve_available": true, "client_available": false, "sharing": true, "serving": true,
                "device_name": "Studio Mac", "phones": [], "devices": [], "device_pairing": null,
                "pairing": { "expires_in_seconds": 200, "approve_automatically": false,
                    "pending": pending.map(|id| json!({ "request_id": id, "name": "Maya’s iPhone",
                        "comparison_code": "482 913", "expires_in_seconds": 200 })) },
            }),
        )
    }

    #[test]
    fn a_phone_asking_to_pair_alerts_off_screen_until_answered() {
        let mut rules = Rules::default();
        let request = event(
            "bridge_pair_request",
            json!({ "request_id": "r1", "name": "Maya’s iPhone", "comparison_code": "482 913", "expires_in_seconds": 300 }),
        );
        assert!(
            rules.on_event(&request, true).is_empty(),
            "the page shows it"
        );
        assert_eq!(
            posted(&rules.on_event(&request, false)),
            [(
                "Maya’s iPhone wants to pair".into(),
                "Open Ratspeak Core to check the code and approve it.".into(),
                Some(PHONE_PAIRING_ROUTE.into()),
                Some(PHONE_PAIRING_ID)
            )]
        );
        assert!(rules.on_event(&request, false).is_empty(), "once");
        assert_eq!(
            rules.tap_route(PHONE_PAIRING_ROUTE),
            Some(json!({ "view": "hosting", "share": "pair" }))
        );
        assert!(
            rules.on_event(&bridge_status(Some("r1")), false).is_empty(),
            "still waiting"
        );
        assert_eq!(
            rules.on_event(&bridge_status(None), false),
            [Step::Withdraw(PHONE_PAIRING_ID)]
        );
        assert!(rules.on_event(&bridge_status(None), false).is_empty());
    }

    #[test]
    fn bluetooth_and_local_network_problems_alert_once() {
        let mut rules = Rules::default();
        let peripheral = event(
            "ble_peer_peripheral_unavailable",
            json!({ "reason": "advertising is not supported." }),
        );
        assert_eq!(
            posted(&rules.on_event(&peripheral, false))[0].1,
            "Advertising is not supported. Bluetooth Peer still connects to devices it finds."
        );
        assert!(rules.on_event(&peripheral, false).is_empty());

        let local = event(
            "auto_unavailable",
            json!({ "interface": "Local", "nic": "en0", "reason": "join failed", "platform": "macos" }),
        );
        assert_eq!(
            posted(&rules.on_event(&local, false))[0],
            (
                "Local couldn't start".into(),
                "Check that Wi-Fi or Ethernet is on.".into(),
                Some(CONNECTIONS_ROUTE.into()),
                Some(LOCAL_NETWORK_ID)
            )
        );
        assert!(rules.on_event(&local, false).is_empty());
        assert_eq!(
            rules.tap_route("lxmf:00"),
            None,
            "only this app's routes open a view"
        );
    }
}
