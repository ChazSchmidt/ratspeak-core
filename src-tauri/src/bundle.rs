//! A platform's bundle configuration as `cargo tauri build` merges it:
//! `tauri.conf.json`, then `tauri.<platform>.conf.json`, as a JSON merge patch.

use std::path::{Path, PathBuf};

use serde_json::Value;

pub fn packaged(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

pub fn config(name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(packaged(name)).unwrap()).unwrap()
}

pub fn platform_config(platform: &str) -> Value {
    let mut merged = config("tauri.conf.json");
    merge(&mut merged, &config(&format!("tauri.{platform}.conf.json")));
    merged
}

pub fn macos_config() -> Value {
    platform_config("macos")
}

/// RFC 7396, which the Tauri CLI applies: `null` removes a key.
fn merge(target: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Default::default());
    }
    let target = target.as_object_mut().unwrap();
    for (key, value) in patch {
        if value.is_null() {
            target.remove(key);
        } else {
            merge(target.entry(key.clone()).or_insert(Value::Null), value);
        }
    }
}
