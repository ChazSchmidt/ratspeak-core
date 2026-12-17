//! One-time move off `RATSPEAK_RNS_CONFIG_DIR`. Earlier Ratspeak ran every
//! identity on that folder; the host gives each identity its own, so the
//! folder's interfaces are copied once into each identity's config and into
//! the seed new identities start from. Its storage (transport identity, path
//! table) is never copied, and the folder itself is left as it was.

use std::path::{Path, PathBuf};

use ratspeak_common::config::RATSPEAK_RNS_CONFIG_DIR_ENV;

use crate::{db, rns_config, state::AppState};

pub const MIGRATED_SETTING: &str = "legacy_rns_config_dir_migrated";

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// Interfaces the folder had, by name.
    pub interfaces: Vec<String>,
    /// Whether its shared-instance setup (attaching to another Reticulum
    /// instance, or its own selector) was carried over.
    pub shared_instance: bool,
}

/// Runs the move if the variable is set and it has not run for this profile.
pub fn migrate_once(state: &AppState) {
    let Some(legacy) = std::env::var_os(RATSPEAK_RNS_CONFIG_DIR_ENV).map(PathBuf::from) else {
        return;
    };
    if db::get_setting(&state.db, MIGRATED_SETTING).as_deref() == Some("1") {
        return;
    }
    let identities = db::get_all_identities(&state.db)
        .into_iter()
        .map(|identity| state.config.identity_rns_config_dir(&identity.hash))
        .collect::<Vec<_>>();
    match migrate(&legacy, &state.config.rns_config_dir, &identities) {
        Ok(outcome) => {
            if db::try_set_setting(&state.db, MIGRATED_SETTING, "1").is_err() {
                tracing::warn!(
                    reason = "move_not_recorded",
                    "RATSPEAK_RNS_CONFIG_DIR move not recorded; it runs again"
                );
                return;
            }
            tracing::info!(
                interfaces = outcome.interfaces.len(),
                shared_instance = outcome.shared_instance,
                "copied RATSPEAK_RNS_CONFIG_DIR's Reticulum configuration into each identity"
            );
            if let Some(notice) = notice(&outcome) {
                *state
                    .legacy_rns_config_notice
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(notice);
            }
        }
        Err(_) => {
            tracing::warn!(
                reason = "move_failed",
                "RATSPEAK_RNS_CONFIG_DIR move failed; it runs again next start"
            );
        }
    }
}

fn notice(outcome: &Outcome) -> Option<String> {
    let count = outcome.interfaces.len();
    let connections = match count {
        0 if !outcome.shared_instance => return None,
        0 => String::new(),
        1 => "1 connection".to_string(),
        n => format!("{n} connections"),
    };
    let copied = match (count, outcome.shared_instance) {
        (0, _) => "the shared instance settings".to_string(),
        (_, true) => format!("{connections} and the shared instance settings"),
        (_, false) => connections,
    };
    Some(format!(
        "Copied {copied} from RATSPEAK_RNS_CONFIG_DIR into each identity. Ratspeak Core no longer reads that folder and left it unchanged."
    ))
}

/// Copies `legacy`'s interfaces into `seed` (the app-private config new
/// identities start from) and every identity folder in `identities`.
pub(crate) fn migrate(
    legacy: &Path,
    seed: &Path,
    identities: &[PathBuf],
) -> std::io::Result<Outcome> {
    let empty = Outcome {
        interfaces: Vec::new(),
        shared_instance: false,
    };
    if same_dir(legacy, seed) {
        return Ok(empty);
    }
    let content = match std::fs::read_to_string(legacy.join("config")) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(empty),
        Err(error) => return Err(error),
    };
    let content = rns_config::strip_legacy_default_auto_interface(&content);
    let blocks = rns_config::interface_blocks(&content);
    // A folder that attaches to another Reticulum instance, or names its own
    // shared instance, keeps doing so; otherwise each identity keeps its own.
    let reticulum = rns_config::has_operator_shared_selector(&content)
        .then(|| rns_config::reticulum_section(&content))
        .flatten();
    rns_config::merge_legacy_config(seed, &blocks, reticulum.as_deref())?;
    for dir in identities {
        if same_dir(legacy, dir) {
            continue;
        }
        crate::seed_identity_rns_config_from_app_private(seed, dir);
        rns_config::merge_legacy_config(dir, &blocks, reticulum.as_deref())?;
    }
    Ok(Outcome {
        interfaces: blocks.into_iter().map(|(name, _)| name).collect(),
        shared_instance: reticulum.is_some(),
    })
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ratspeak-legacy-rns-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const LEGACY: &str = "[reticulum]\nenable_transport = False\nshare_instance = Yes\n\n[interfaces]\n  [[Home server]]\n    type = TCPClientInterface\n    enabled = yes\n    target_host = 10.0.0.2\n    target_port = 4242\n\n  [[Radio]]\n    type = RNodeInterface\n    enabled = yes\n    port = /dev/ttyUSB0\n    frequency = 867200000\n    bandwidth = 125000\n    txpower = 7\n    spreadingfactor = 8\n    codingrate = 5\n";

    fn names(dir: &Path) -> Vec<String> {
        let content = rns_config::read_config(dir).unwrap();
        rns_config::interface_blocks(&content)
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    #[test]
    fn interfaces_reach_the_seed_and_every_identity_but_storage_never_does() {
        let legacy = temp("src");
        std::fs::write(legacy.join("config"), LEGACY).unwrap();
        std::fs::create_dir_all(legacy.join("storage")).unwrap();
        std::fs::write(legacy.join("storage/transport_identity"), b"secret").unwrap();
        let seed = temp("seed");
        let fresh = temp("fresh");
        let existing = temp("existing");
        std::fs::write(
            existing.join("config"),
            "[reticulum]\nshare_instance = No\n\n[interfaces]\n  [[Home server]]\n    type = TCPClientInterface\n    enabled = yes\n    target_host = 192.168.1.9\n    target_port = 4242\n",
        )
        .unwrap();

        let outcome = migrate(&legacy, &seed, &[fresh.clone(), existing.clone()]).unwrap();

        assert_eq!(outcome.interfaces, ["Home server", "Radio"]);
        assert!(!outcome.shared_instance);
        assert_eq!(names(&seed), ["Home server", "Radio"]);
        assert_eq!(names(&fresh), ["Home server", "Radio"]);
        // An identity's own interface of the same name wins.
        let existing_config = rns_config::read_config(&existing).unwrap();
        assert!(existing_config.contains("192.168.1.9"));
        assert!(!existing_config.contains("10.0.0.2"));
        assert_eq!(names(&existing), ["Home server", "Radio"]);
        for dir in [&seed, &fresh, &existing] {
            assert!(!dir.join("storage").exists());
            let config = rns_config::read_config(dir).unwrap();
            assert!(!config.contains("share_instance = Yes"), "{config}");
        }
        assert_eq!(
            std::fs::read_to_string(legacy.join("config")).unwrap(),
            LEGACY
        );
    }

    #[test]
    fn a_shared_instance_client_keeps_attaching_the_same_way() {
        let legacy = temp("client");
        std::fs::write(
            legacy.join("config"),
            "[reticulum]\nshare_instance = Yes\nshared_instance_type = tcp\nshared_instance_port = 37428\ninstance_control_port = 37429\nrpc_key = 0011\n\n[interfaces]\n",
        )
        .unwrap();
        let seed = temp("client-seed");
        let identity = temp("client-identity");

        let outcome = migrate(&legacy, &seed, std::slice::from_ref(&identity)).unwrap();

        assert!(outcome.interfaces.is_empty());
        assert!(outcome.shared_instance);
        for dir in [&seed, &identity] {
            let config = rns_config::read_config(dir).unwrap();
            assert!(config.contains("shared_instance_type = tcp"), "{config}");
            assert!(config.contains("rpc_key = 0011"), "{config}");
            assert!(rns_config::has_operator_shared_selector(&config));
        }
        assert!(
            notice(&outcome)
                .unwrap()
                .contains("the shared instance settings")
        );
    }

    #[test]
    fn the_profile_s_own_folder_or_a_missing_one_moves_nothing() {
        let seed = temp("self");
        std::fs::write(seed.join("config"), LEGACY).unwrap();
        let outcome = migrate(&seed, &seed, &[]).unwrap();
        assert!(outcome.interfaces.is_empty());
        assert_eq!(notice(&outcome), None);

        let missing = seed.join("absent");
        let outcome = migrate(&missing, &temp("missing-seed"), &[]).unwrap();
        assert!(outcome.interfaces.is_empty());
    }

    #[test]
    fn the_notice_counts_connections() {
        let one = Outcome {
            interfaces: vec!["A".into()],
            shared_instance: false,
        };
        assert!(
            notice(&one).unwrap().starts_with(
                "Copied 1 connection from RATSPEAK_RNS_CONFIG_DIR into each identity."
            )
        );
        let two = Outcome {
            interfaces: vec!["A".into(), "B".into()],
            shared_instance: true,
        };
        assert!(
            notice(&two)
                .unwrap()
                .contains("2 connections and the shared instance settings")
        );
    }
}
