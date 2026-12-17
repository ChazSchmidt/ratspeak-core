//! The first-run agreement an app's user accepted: each document's version
//! (its effective date) and when. Kept in the app's own preferences, so it
//! answers before any host runs; each app keeps its own.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tauri::AppHandle;

use crate::{ShellError, preferences};

pub const PREFERENCE: &str = ratspeak_common::agreement::PREFERENCE;
const MAX_DOCUMENTS: usize = 8;

/// The stored acceptance, or null when this app has none.
pub fn stored(preferences: &Value) -> Value {
    if ratspeak_common::agreement::accepted(preferences) {
        preferences[PREFERENCE].clone()
    } else {
        Value::Null
    }
}

/// A desktop's Ratspeak: whether Ratspeak Core's own agreement is accepted,
/// as Core's window saved it in its app folder. Before it no Core host runs,
/// so Ratspeak opens Core's window on it.
pub fn core_accepted() -> bool {
    ratspeak_ipc_client::core_app_dir()
        .is_some_and(|dir| ratspeak_common::agreement::accepted_in(&dir))
}

fn document_id(id: &str) -> bool {
    (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

/// An effective date, `YYYY-MM-DD`, which orders as text.
fn version(value: &str) -> bool {
    value.len() == 10
        && value.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// What an acceptance stores: the version of every document the person viewed, and when.
pub fn record(documents: &Value, at: u64) -> Result<Value, ShellError> {
    let documents = documents
        .as_object()
        .filter(|documents| (1..=MAX_DOCUMENTS).contains(&documents.len()))
        .ok_or_else(|| ShellError::bad_request("An agreement names one to eight documents"))?;
    for (id, value) in documents {
        if !document_id(id) || !value.as_str().is_some_and(version) {
            return Err(ShellError::bad_request(format!(
                "Unknown document or version: {id}"
            )));
        }
    }
    Ok(json!({ "documents": documents, "at": at }))
}

#[tauri::command]
pub fn agreement_state(app: AppHandle) -> Value {
    json!({ "accepted": stored(&preferences::read(&app)) })
}

#[tauri::command]
pub fn accept_agreement(app: AppHandle, documents: Value) -> Result<Value, ShellError> {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    let accepted = record(&documents, at)?;
    preferences::write(&app, PREFERENCE, accepted.clone())?;
    Ok(json!({ "accepted": accepted }))
}

/// Delete everything: the next run asks again, as a fresh install does.
#[tauri::command]
pub fn forget_agreement(app: AppHandle) -> Result<(), ShellError> {
    preferences::write(&app, PREFERENCE, Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_acceptance_keeps_each_documents_version_and_refuses_anything_else() {
        let documents = json!({ "terms": "2026-08-15", "privacy": "2026-11-21" });
        assert_eq!(
            record(&documents, 7).unwrap(),
            json!({ "documents": documents, "at": 7 })
        );
        for bad in [
            json!({}),
            json!([]),
            json!({ "Terms": "2026-08-15" }),
            json!({ "terms": "2026-8-15" }),
            json!({ "terms": "2026/08/15" }),
            json!({ "terms": 20260815 }),
            json!({ "a": "2026-08-15", "b": "2026-08-15", "c": "2026-08-15", "d": "2026-08-15",
                    "e": "2026-08-15", "f": "2026-08-15", "g": "2026-08-15", "h": "2026-08-15",
                    "i": "2026-08-15" }),
        ] {
            assert_eq!(record(&bad, 0).unwrap_err().code, "bad_request", "{bad}");
        }
    }

    #[test]
    fn only_a_record_with_documents_reads_as_accepted() {
        let accepted = json!({ "documents": { "terms": "2026-08-15" }, "at": 1 });
        assert_eq!(
            stored(&json!({ "agreement": accepted.clone(), "tray_icon": true })),
            accepted
        );
        assert_eq!(stored(&json!({})), Value::Null);
        assert_eq!(stored(&json!({ "agreement": true })), Value::Null);
        assert_eq!(stored(&json!({ "agreement": { "at": 1 } })), Value::Null);
    }

    #[test]
    fn a_forgotten_acceptance_reads_as_none_and_keeps_the_other_preferences() {
        let dir = std::env::temp_dir().join(format!(
            "ratspeak-shell-agreement-forget-{}",
            std::process::id()
        ));
        let path = dir.join(preferences::FILE);
        preferences::write_file(&path, "tray_icon", json!(false)).unwrap();
        let accepted = record(&json!({ "data": "2026-11-21" }), 9).unwrap();
        preferences::write_file(&path, PREFERENCE, accepted).unwrap();
        preferences::write_file(&path, PREFERENCE, Value::Null).unwrap();
        let read = preferences::read_file(Some(&path));
        assert_eq!(stored(&read), Value::Null);
        assert!(!ratspeak_common::agreement::accepted(&read));
        assert_eq!(read["tray_icon"], json!(false));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_acceptance_is_written_beside_the_other_preferences() {
        let dir =
            std::env::temp_dir().join(format!("ratspeak-shell-agreement-{}", std::process::id()));
        let path = dir.join(preferences::FILE);
        preferences::write_file(&path, "tray_icon", json!(false)).unwrap();
        let accepted = record(&json!({ "data": "2026-11-21" }), 9).unwrap();
        preferences::write_file(&path, PREFERENCE, accepted.clone()).unwrap();
        let read = preferences::read_file(Some(&path));
        assert_eq!(stored(&read), accepted);
        assert_eq!(read["tray_icon"], json!(false));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
