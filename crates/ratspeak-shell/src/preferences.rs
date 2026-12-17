//! An app's own preferences: settings it reads before or without a host, kept
//! in `preferences.json` in the app's data folder.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tauri::{AppHandle, Manager, Runtime};

use crate::ShellError;

pub const FILE: &str = ratspeak_common::agreement::PREFERENCES;

pub fn path<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|dir| dir.join(FILE))
}

/// The stored preferences; a missing or unreadable file reads as none.
pub fn read_file(path: Option<&Path>) -> Value {
    path.and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

pub fn read<R: Runtime>(app: &AppHandle<R>) -> Value {
    read_file(path(app).as_deref())
}

/// Sets one preference and keeps the others.
pub fn write_file(path: &Path, key: &str, value: Value) -> std::io::Result<()> {
    let mut preferences = read_file(Some(path));
    preferences[key] = value;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, preferences.to_string())
}

pub fn write<R: Runtime>(app: &AppHandle<R>, key: &str, value: Value) -> Result<(), ShellError> {
    let path =
        path(app).ok_or_else(|| ShellError::internal("No folder for this app's preferences"))?;
    write_file(&path, key, value)
        .map_err(|error| ShellError::internal(format!("Could not save the preference: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preference_is_written_beside_the_others_and_a_bad_file_reads_as_none() {
        let dir = std::env::temp_dir().join(format!("ratspeak-shell-prefs-{}", std::process::id()));
        let path = dir.join("nested").join(FILE);
        assert_eq!(read_file(Some(&path)), json!({}));
        write_file(&path, "a", json!(true)).unwrap();
        write_file(&path, "b", json!(false)).unwrap();
        assert_eq!(read_file(Some(&path)), json!({ "a": true, "b": false }));
        std::fs::write(&path, "[1]").unwrap();
        assert_eq!(read_file(Some(&path)), json!({}));
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(read_file(Some(&path)), json!({}));
        write_file(&path, "a", json!(1)).unwrap();
        assert_eq!(read_file(Some(&path)), json!({ "a": 1 }));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
