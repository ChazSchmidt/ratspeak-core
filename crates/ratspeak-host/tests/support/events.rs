//! Events must reach clients exactly as the contract types them.

use ratspeak_ipc::events::{AttachedClient, CLIENTS_EVENT};
use ratspeak_ipc_client::EventEnvelope;
use ratspeak_ipc_client::api::Event;
use ratspeak_ipc_client::api::events::{Visitor, visit_all};

/// `event` decodes into its contract payload and encodes back unchanged.
pub fn round_trips(event: &EventEnvelope) {
    if event.name == CLIENTS_EVENT {
        let clients: Vec<AttachedClient> =
            serde_json::from_value(event.payload.clone()).expect("host_clients decodes");
        assert_eq!(serde_json::to_value(clients).unwrap(), event.payload);
        return;
    }
    struct Check<'a> {
        event: &'a EventEnvelope,
        known: bool,
    }
    impl Visitor for Check<'_> {
        fn visit<E: Event>(&mut self) {
            let Some(decoded) = ratspeak_ipc_client::event_payload::<E>(self.event) else {
                return;
            };
            let payload = decoded.unwrap_or_else(|error| {
                panic!(
                    "`{}` does not decode: {error}\n{}",
                    E::NAME,
                    self.event.payload
                )
            });
            assert_eq!(
                serde_json::to_value(&payload).unwrap(),
                self.event.payload,
                "`{}` encodes differently",
                E::NAME
            );
            self.known = true;
        }
    }
    let mut check = Check {
        event,
        known: false,
    };
    visit_all(&mut check);
    assert!(check.known, "`{}` is not in the contract", event.name);
}
