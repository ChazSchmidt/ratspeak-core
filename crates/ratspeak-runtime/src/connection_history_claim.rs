//! Servers recorded before connection history was kept per identity carry no
//! identity. Each identity gets the ones its own Reticulum configuration
//! names; the rest are dropped, so no identity lists another's servers.

use std::path::Path;

use rns_runtime::config::Config;

use crate::{db, rns_config, state::AppState};

/// Runs once, while any unassigned server remains.
pub fn claim_once(state: &AppState) {
    if !db::has_unassigned_connection_history(&state.db) {
        return;
    }
    let mut claims = Vec::new();
    for identity in db::get_all_identities(&state.db) {
        let dir = state.config.identity_rns_config_dir(&identity.hash);
        for (host, port) in configured_servers(&dir) {
            claims.push((identity.hash.clone(), host, port));
        }
    }
    match db::claim_connection_history(&state.db, &claims) {
        Ok(claimed) => tracing::info!(claimed, "connection history assigned to its identities"),
        Err(_) => tracing::warn!(
            reason = "claim_failed",
            "connection history not assigned; it runs again"
        ),
    }
}

/// `(host, port)` of every interface in `config_dir` that connects out.
fn configured_servers(config_dir: &Path) -> Vec<(String, i64)> {
    let Some(content) = rns_config::read_config(config_dir) else {
        return Vec::new();
    };
    let Ok(config) = Config::parse(&content) else {
        return Vec::new();
    };
    config
        .subsections("interfaces")
        .into_iter()
        .filter_map(|(_, section)| {
            let host = section.get("target_host")?.trim().to_string();
            let port = section.get("target_port")?.trim().parse::<i64>().ok()?;
            (!host.is_empty()).then_some((host, port))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_outgoing_servers_are_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config"),
            "[reticulum]\n\n[interfaces]\n  [[Hub]]\n    type = TCPClientInterface\n    target_host = hub.example\n    target_port = 4242\n\n  [[Listen]]\n    type = TCPServerInterface\n    listen_port = 4242\n\n  [[Backbone]]\n    type = BackboneInterface\n    target_host = bb.example\n    target_port = 4243\n",
        )
        .unwrap();
        assert_eq!(
            configured_servers(dir.path()),
            [
                ("hub.example".to_string(), 4242),
                ("bb.example".to_string(), 4243)
            ]
        );
        assert!(configured_servers(&dir.path().join("missing")).is_empty());
    }
}
