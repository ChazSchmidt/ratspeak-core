use std::sync::Arc;

use crate::db;
use crate::propagation::PropagationMode;
use crate::state::{ActiveIdentitySnapshot, AppState};

pub const ANNOUNCED_DISPLAY_NAME_MAX_BYTES: usize = 128;
pub const ANNOUNCED_STATUS_MAX_BYTES: usize = 50;

pub fn validate_hex(value: &str, min_len: usize, max_len: usize) -> bool {
    if value.len() < min_len || value.len() > max_len {
        return false;
    }
    value.chars().all(|c| c.is_ascii_hexdigit())
}

/// Returns a privacy-safe abbreviation only for protocol-shaped identifiers.
///
/// Reticulum destination and identity hashes are 16 bytes, while LXMF message
/// hashes are 32 bytes. Refusing every other shape prevents diagnostics from
/// turning an arbitrary database value, filename stem, or user input into an
/// eight-character content leak.
pub fn diagnostic_short_protocol_id(value: &str) -> Option<&str> {
    if !matches!(value.len(), 32 | 64) || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    value.get(..8)
}

pub fn is_protocol_hash_16(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn sanitize_text(value: &str, max_len: usize) -> String {
    value
        .chars()
        .take(max_len)
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn sanitize_announced_display_name(value: &str) -> Result<String, String> {
    let sanitized = value.replace('\0', "");
    let trimmed = sanitized.trim();
    if trimmed.len() > ANNOUNCED_DISPLAY_NAME_MAX_BYTES {
        return Err(format!(
            "Display name must be {ANNOUNCED_DISPLAY_NAME_MAX_BYTES} UTF-8 bytes or less"
        ));
    }
    Ok(trimmed.to_string())
}

pub fn sanitize_announced_status(value: &str) -> Result<String, String> {
    let sanitized = value.replace('\0', "").replace(['\r', '\n', '\t'], " ");
    let trimmed = sanitized.trim();
    if trimmed.len() > ANNOUNCED_STATUS_MAX_BYTES {
        return Err(format!(
            "Status must be {ANNOUNCED_STATUS_MAX_BYTES} UTF-8 bytes or less"
        ));
    }
    Ok(trimmed.to_string())
}

/// Active identity's row via the generation-stamped cache. Hot async paths
/// call this every poll/announce/message/propagated send; the sync DB read
/// only happens when an identity-table write bumped `db::identity_generation`.
/// A failed read also returns `None` but is never cached.
pub fn active_identity_row(state: &AppState) -> Option<Arc<ActiveIdentitySnapshot>> {
    let generation = db::identity_generation();
    if let Ok(cache) = state.active_identity_cache.lock()
        && let Some((_, snapshot)) = cache
            .as_ref()
            .filter(|(cached_generation, _)| *cached_generation == generation)
    {
        return snapshot.clone();
    }

    let Ok(active) = db::get_active_identity(&state.db) else {
        return None;
    };
    let snapshot = active.map(|id| {
        Arc::new(ActiveIdentitySnapshot {
            propagation_mode: PropagationMode::parse(&id.propagation_mode).unwrap_or_default(),
            favor_static: id.propagation_auto_favor_static,
            propagation_node: id.propagation_node,
            hash: id.hash,
            lxmf_hash: id.lxmf_hash,
        })
    });
    // A slower reader of an older generation never replaces a newer entry.
    if let Ok(mut cache) = state.active_identity_cache.lock()
        && cache
            .as_ref()
            .is_none_or(|(cached_generation, _)| *cached_generation <= generation)
    {
        *cache = Some((generation, snapshot.clone()));
    }
    snapshot
}

/// Active identity's (hash, lxmf_hash); see [`active_identity_row`].
pub fn active_identity_snapshot(state: &AppState) -> Option<(String, String)> {
    active_identity_row(state).map(|id| (id.hash.clone(), id.lxmf_hash.clone()))
}

/// The cache, current for this generation, holds no active identity. Never
/// reads the database: an unknown state is not absent.
pub fn active_identity_known_absent(state: &AppState) -> bool {
    let generation = db::identity_generation();
    state
        .active_identity_cache
        .lock()
        .is_ok_and(|cache| matches!(cache.as_ref(), Some((cached, None)) if *cached == generation))
}

pub fn active_identity_id(state: &AppState) -> String {
    active_identity_row(state)
        .map(|id| id.hash.clone())
        .unwrap_or_default()
}

/// The identity a write made now belongs to: empty when the current task's
/// session has ended, so an ended identity's late work records nothing under
/// the identity that replaced it.
pub fn session_identity_id(state: &AppState) -> String {
    match ratspeak_common::session::current() {
        Some(session) if session != state.current_session() => String::new(),
        _ => active_identity_id(state),
    }
}

pub fn active_lxmf_hash(state: &AppState) -> String {
    active_identity_row(state)
        .map(|id| id.lxmf_hash.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announced_display_name_limit_counts_utf8_bytes() {
        assert!(
            sanitize_announced_display_name(&"a".repeat(ANNOUNCED_DISPLAY_NAME_MAX_BYTES)).is_ok()
        );
        assert!(
            sanitize_announced_display_name(&"😀".repeat(ANNOUNCED_DISPLAY_NAME_MAX_BYTES / 4))
                .is_ok()
        );
        assert!(sanitize_announced_display_name(&"😀".repeat(33)).is_err());
    }

    #[test]
    fn announced_status_limit_counts_utf8_bytes_and_allows_empty() {
        assert!(sanitize_announced_status("").is_ok());
        assert!(sanitize_announced_status(&"a".repeat(ANNOUNCED_STATUS_MAX_BYTES)).is_ok());
        assert!(sanitize_announced_status(&"😀".repeat(ANNOUNCED_STATUS_MAX_BYTES / 4)).is_ok());
        assert!(sanitize_announced_status(&"😀".repeat(13)).is_err());
    }

    #[test]
    fn announced_status_is_single_line_metadata() {
        assert_eq!(
            sanitize_announced_status("  hello\nthere\tfriend\0  ").unwrap(),
            "hello there friend"
        );
    }

    #[test]
    fn diagnostic_protocol_abbreviations_reject_arbitrary_text() {
        assert_eq!(
            diagnostic_short_protocol_id("0123456789abcdef0123456789abcdef"),
            Some("01234567")
        );
        assert_eq!(
            diagnostic_short_protocol_id(
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            ),
            Some("01234567")
        );
        for malformed in [
            "human-label",
            "human-label.ratchet",
            "0123456789abcdef",
            "0123456789abcdef0123456789abcdef0",
            "0123456789abcdef0123456789abcdeg",
        ] {
            assert_eq!(diagnostic_short_protocol_id(malformed), None);
        }
    }
}
