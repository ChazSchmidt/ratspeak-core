//! The first-run agreement as each app's window keeps it, in its own
//! `preferences.json` (`ratspeak_shell::agreement` writes it). Read where no
//! window runs: Ratspeak Core's host never runs on the network, nor takes a
//! profile, before Core's own agreement is accepted.

use std::path::Path;

use serde_json::Value;

/// An app's own preferences file, in its app folder.
pub const PREFERENCES: &str = "preferences.json";
/// The preference that holds the agreement.
pub const PREFERENCE: &str = "agreement";

/// Whether `preferences` hold an acceptance: a record naming its documents.
pub fn accepted(preferences: &Value) -> bool {
    preferences[PREFERENCE]
        .get("documents")
        .is_some_and(Value::is_object)
}

/// Whether the app whose folder is `app_dir` has its agreement accepted; a
/// missing or unreadable file is not.
pub fn accepted_in(app_dir: &Path) -> bool {
    std::fs::read(app_dir.join(PREFERENCES))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .is_some_and(|preferences| accepted(&preferences))
}

/// A profile's `.ratspeak` folder holds an identity's key (one of its own,
/// or in `identities/`), so a first run has something to move in.
pub fn has_identity_material(ratspeak_dir: &Path) -> bool {
    fn key_in(dir: &Path) -> bool {
        ["identity", "identity.enc", "identity.hwid"]
            .iter()
            .any(|name| dir.join(name).exists())
    }
    key_in(ratspeak_dir)
        || std::fs::read_dir(ratspeak_dir.join("identities"))
            .map(|entries| entries.flatten().any(|entry| key_in(&entry.path())))
            .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_record_with_documents_is_an_acceptance() {
        assert!(accepted(
            &json!({ "agreement": { "documents": { "terms": "2026-11-22" }, "at": 1 } })
        ));
        for none in [
            json!({}),
            json!({ "agreement": true }),
            json!({ "agreement": { "at": 1 } }),
            json!({ "agreement": { "documents": [] } }),
            json!([]),
        ] {
            assert!(!accepted(&none), "{none}");
        }
    }

    #[test]
    fn an_app_folder_answers_from_its_file_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("ratspeak-agreement-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!accepted_in(&dir), "no folder");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(PREFERENCES), b"not json").unwrap();
        assert!(!accepted_in(&dir), "unreadable");
        std::fs::write(dir.join(PREFERENCES), br#"{"tray_icon":true}"#).unwrap();
        assert!(!accepted_in(&dir));
        std::fs::write(
            dir.join(PREFERENCES),
            br#"{"agreement":{"documents":{"data":"2026-11-21"},"at":3}}"#,
        )
        .unwrap();
        assert!(accepted_in(&dir));

        let profile = dir.join(".ratspeak");
        std::fs::create_dir_all(profile.join("identities/a1")).unwrap();
        assert!(!has_identity_material(&profile));
        std::fs::write(profile.join("identities/a1/identity.enc"), b"").unwrap();
        assert!(has_identity_material(&profile));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
