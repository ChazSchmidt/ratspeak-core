//! Your devices: the host's side of `ratspeak-bridge-runtime`. The bridge runs
//! there; this module hands it the profile, Reticulum, storage and events.

use std::path::PathBuf;

use ratspeak_api::bridge::{BridgePairRequest, BridgeStatus};
use ratspeak_api::events;
pub use ratspeak_bridge_runtime::*;

use crate::profile::Feature;
use crate::state::AppState;

impl BridgeHost for AppState {
    fn bridge(&self) -> &Bridge {
        &self.bridge
    }

    fn require(&self, feature: BridgeFeature) -> Result<(), &'static str> {
        self.profile().require(match feature {
            BridgeFeature::Serve => Feature::BridgeServe,
            BridgeFeature::Client => Feature::BridgeClient,
            BridgeFeature::LocalNetwork => Feature::LocalNetwork,
            BridgeFeature::BluetoothPeer => Feature::BlePeer,
        })
    }

    fn reticulum(&self) -> Option<RunningReticulum> {
        let rns = self.rns.read().ok()?;
        let manager = rns.as_ref()?;
        Some(RunningReticulum {
            handle: manager.handle.clone(),
            uptime: manager.started().elapsed(),
        })
    }

    fn rns_config_dir(&self) -> PathBuf {
        self.config.rns_config_dir.clone()
    }

    fn save_settings(&self, json: String) -> HostFuture<Result<(), ()>> {
        let db = self.db.clone();
        Box::pin(async move {
            crate::db::spawn_db(db, move |pool| {
                crate::db::try_set_setting(&pool, SETTINGS_KEY, &json)
            })
            .await
            .map_err(|_| ())?
            .map_err(|_| ())
        })
    }

    fn bridge_changed(&self, status: &BridgeStatus) {
        self.emit::<events::BridgeChanged>(status);
    }

    fn pair_requested(&self, request: &BridgePairRequest) {
        self.emit::<events::BridgePairRequest>(request);
    }

    fn public_server_name(&self, id: &str) -> Option<&'static str> {
        crate::public_tcp_server_name(id)
    }
}
