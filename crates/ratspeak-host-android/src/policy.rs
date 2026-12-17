//! What the Android boundary accepts: a closed network vocabulary, monotonic
//! callback sequences, and the exact BLE RNode request Kotlin validates.
//! Only Android calls it; elsewhere it is built for its tests.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "android")]
use ratspeak_host::mobile_platform::NativeBleRnodeRequest;
#[cfg(all(test, not(target_os = "android")))]
use ratspeak_runtime::mobile_platform::NativeBleRnodeRequest;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NetworkType {
    Wifi,
    Cellular,
    Ethernet,
    None,
    Unknown,
}

impl NetworkType {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "wifi" => Some(Self::Wifi),
            "cellular" => Some(Self::Cellular),
            "ethernet" => Some(Self::Ethernet),
            "none" => Some(Self::None),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Wifi => "wifi",
            Self::Cellular => "cellular",
            Self::Ethernet => "ethernet",
            Self::None => "none",
            Self::Unknown => "unknown",
        }
    }
}

/// The client kinds the network service hands a connection over for: its own
/// window, Ratspeak, and other apps signed with its key.
pub(crate) fn handed_over_kind(kind: &str) -> bool {
    matches!(kind, "network_app" | "messenger" | "browser")
}

/// Accepts `sequence` only if it is newer than every one accepted before.
pub(crate) fn accept_monotonic_sequence(counter: &AtomicU64, sequence: u64) -> bool {
    let mut observed = counter.load(Ordering::Acquire);
    loop {
        if sequence <= observed {
            return false;
        }
        match counter.compare_exchange_weak(observed, sequence, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return true,
            Err(current) => observed = current,
        }
    }
}

#[cfg(any(target_os = "android", test))]
pub(crate) fn valid_ble_native_request(request: &NativeBleRnodeRequest) -> bool {
    request.tcp_port != 0
        && request.native_generation <= i64::MAX as u64
        && request.activity_operation.len() == 32
        && request
            .activity_operation
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        && valid_ble_mac_address(&request.address)
}

#[cfg(any(target_os = "android", test))]
fn valid_ble_mac_address(address: &str) -> bool {
    let bytes = address.as_bytes();
    bytes.len() == 17
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 2 | 5 | 8 | 11 | 14) {
                *byte == b':'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

#[cfg(any(target_os = "android", test))]
fn ble_request_matches(
    current: Option<&NativeBleRnodeRequest>,
    candidate: &NativeBleRnodeRequest,
) -> bool {
    current.is_some_and(|current| {
        current.activity_operation == candidate.activity_operation
            && current.native_generation == candidate.native_generation
    })
}

/// Kotlin binds a different-port replacement before displacing the prior
/// owner, but a same-port replacement must tombstone the prior listener before
/// rebinding. Mirror that exact admission contract after synchronous reject.
#[cfg(any(target_os = "android", test))]
fn failed_ble_replacement_owner(
    previous: Option<NativeBleRnodeRequest>,
    rejected: NativeBleRnodeRequest,
) -> Option<NativeBleRnodeRequest> {
    previous.filter(|previous| previous.tcp_port != rejected.tcp_port)
}

#[cfg(any(target_os = "android", test))]
pub(crate) fn owner_after_rejected_ble_replacement(
    current: Option<NativeBleRnodeRequest>,
    previous: Option<NativeBleRnodeRequest>,
    rejected: NativeBleRnodeRequest,
) -> Option<NativeBleRnodeRequest> {
    if ble_request_matches(current.as_ref(), &rejected) {
        failed_ble_replacement_owner(previous, rejected)
    } else {
        current
    }
}

/// Closed reasons a native BLE RNode is still being retried; anything else
/// stays unexplained rather than forwarding platform text.
pub(crate) fn native_ble_waiting_reason(code: &str) -> Option<&'static str> {
    Some(match code {
        "not_reachable" => "not_reachable",
        "link_lost" => "link_lost",
        "service_missing" => "service_missing",
        "bluetooth_off" => "bluetooth_off",
        "permission_needed" => "permission_needed",
        "radio_disconnected" => "radio_disconnected",
        "radio_unresponsive" => "radio_unresponsive",
        "connect_failed" => "connect_failed",
        _ => return None,
    })
}

/// The closed reason a native BLE RNode failed with; anything else is
/// `connect_failed`.
pub(crate) fn native_ble_failure_reason(code: Option<&str>) -> &'static str {
    match code {
        Some("bluetooth_off") => "bluetooth_off",
        Some("permission_needed") => "permission_needed",
        Some("pairing_required") => "pairing_required",
        Some("bond_timeout") => "bond_timeout",
        Some("pin_rejected") => "pin_rejected",
        Some("pairing_window_closed") => "pairing_window_closed",
        Some("stale_bond") => "stale_bond",
        Some("bridge_unavailable") => "bridge_unavailable",
        Some("radio_disconnected") => "radio_disconnected",
        Some("auto_resume_disabled") => "auto_resume_disabled",
        _ => "connect_failed",
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use super::*;

    fn ble_request(token: char, generation: u64, tcp_port: u16) -> NativeBleRnodeRequest {
        NativeBleRnodeRequest {
            address: "00:11:22:33:44:55".to_string(),
            tcp_port,
            activity_operation: token.to_string().repeat(32),
            native_generation: generation,
            name: "RNode".to_string(),
            port: "ble://00:11:22:33:44:55".to_string(),
            frequency: 915_000_000,
            bandwidth: 125_000,
            spreading_factor: 7,
            coding_rate: 5,
            tx_power: 14,
            mode: Some("roaming".to_string()),
            mode_value: 2,
            airtime_limit_short: None,
            airtime_limit_long: None,
            id_interval: None,
            id_callsign: None,
            saved_startup: false,
        }
    }

    #[test]
    fn only_the_kinds_the_service_assigns_are_handed_over() {
        for kind in ["network_app", "messenger", "browser"] {
            assert!(handed_over_kind(kind), "{kind}");
        }
        for kind in ["cli", "third_party", "", "Messenger", "messenger "] {
            assert!(!handed_over_kind(kind), "{kind:?}");
        }
    }

    #[test]
    fn ble_reasons_are_closed_vocabularies() {
        for code in [
            "not_reachable",
            "link_lost",
            "service_missing",
            "bluetooth_off",
            "permission_needed",
            "radio_disconnected",
            "radio_unresponsive",
            "connect_failed",
        ] {
            assert_eq!(native_ble_waiting_reason(code), Some(code));
        }
        for code in [
            "stale_bond",
            "Exception: SecurityException",
            "",
            "status=133",
        ] {
            assert_eq!(native_ble_waiting_reason(code), None, "{code}");
        }
        assert_eq!(native_ble_failure_reason(Some("stale_bond")), "stale_bond");
        assert_eq!(
            native_ble_failure_reason(Some("GATT status=133")),
            "connect_failed"
        );
        assert_eq!(native_ble_failure_reason(None), "connect_failed");
    }

    #[test]
    fn network_type_is_a_closed_vocabulary() {
        for value in ["wifi", "cellular", "ethernet", "none", "unknown"] {
            assert_eq!(
                NetworkType::parse(value).map(NetworkType::as_str),
                Some(value)
            );
        }
        for value in ["", "WIFI", "vpn", "wifi;alert(1)"] {
            assert!(NetworkType::parse(value).is_none(), "{value}");
        }
    }

    #[test]
    fn sequences_reject_stale_and_duplicate_callbacks() {
        let counter = AtomicU64::new(10);
        assert!(accept_monotonic_sequence(&counter, 11));
        assert!(!accept_monotonic_sequence(&counter, 11));
        assert!(!accept_monotonic_sequence(&counter, 10));
        assert!(accept_monotonic_sequence(&counter, 12));
    }

    #[test]
    fn a_rejected_replacement_keeps_only_a_prior_owner_on_another_port() {
        let prior = ble_request('a', 1, 31_000);
        let retained = owner_after_rejected_ble_replacement(
            Some(ble_request('b', 2, 31_001)),
            Some(prior.clone()),
            ble_request('b', 2, 31_001),
        )
        .expect("a different-port rejection keeps the live prior owner");
        assert_eq!(retained.activity_operation, prior.activity_operation);
        assert!(
            owner_after_rejected_ble_replacement(
                Some(ble_request('b', 2, 31_000)),
                Some(prior.clone()),
                ble_request('b', 2, 31_000),
            )
            .is_none()
        );
        // A terminal callback already took the candidate: never resurrect.
        assert!(
            owner_after_rejected_ble_replacement(None, Some(prior), ble_request('b', 2, 31_001))
                .is_none()
        );
    }

    #[test]
    fn the_ble_request_validator_matches_kotlin() {
        let valid = ble_request('a', i64::MAX as u64, 31_000);
        assert!(valid_ble_native_request(&valid));
        let mut invalid = valid.clone();
        invalid.activity_operation = "g".repeat(32);
        assert!(!valid_ble_native_request(&invalid));
        invalid = valid.clone();
        invalid.activity_operation = "a".repeat(31);
        assert!(!valid_ble_native_request(&invalid));
        invalid = valid.clone();
        invalid.address = "001122334455".to_string();
        assert!(!valid_ble_native_request(&invalid));
        invalid = valid.clone();
        invalid.tcp_port = 0;
        assert!(!valid_ble_native_request(&invalid));
        invalid = valid;
        invalid.native_generation = i64::MAX as u64 + 1;
        assert!(!valid_ble_native_request(&invalid));
    }
}
