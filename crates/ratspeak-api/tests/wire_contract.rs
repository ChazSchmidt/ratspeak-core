//! `api/wire-contract.json` is the contract this build speaks. After a
//! deliberate change, regenerate it with
//! `RATSPEAK_WRITE_WIRE_CONTRACT=1 cargo test -p ratspeak-api --test wire_contract`;
//! `tools/check-wire-contract.py` then says whether `API_VERSION` must move.

use std::path::Path;

#[test]
fn the_wire_contract_snapshot_is_current() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../api/wire-contract.json");
    let current = serde_json::to_string_pretty(&ratspeak_api::wire::contract()).unwrap() + "\n";
    if std::env::var_os("RATSPEAK_WRITE_WIRE_CONTRACT").is_some() {
        std::fs::write(&path, &current).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == current,
        "the wire contract changed: review it, regenerate api/wire-contract.json \
         (RATSPEAK_WRITE_WIRE_CONTRACT=1 cargo test -p ratspeak-api --test wire_contract) \
         and bump API_VERSION if tools/check-wire-contract.py calls it breaking"
    );
}

#[test]
fn every_command_and_event_is_in_the_contract() {
    let contract = ratspeak_api::wire::contract();
    let commands = contract["commands"].as_object().unwrap();
    let events = contract["events"].as_object().unwrap();
    assert_eq!(events.len(), ratspeak_api::events::NAMES.len());
    for name in ratspeak_api::events::NAMES {
        assert!(events.contains_key(*name), "{name}");
    }
    for name in ratspeak_api::SECRET_REPLIES {
        assert!(commands.contains_key(*name), "{name}");
    }
    assert!(commands.len() > 200, "{} commands", commands.len());
}
