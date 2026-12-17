//! LXMF paper messages: create, preview, and file `lxm://` URIs.
//!
//! Errors carry stable `paper_*` codes; `paper_too_long` names the overage in
//! its message.

use std::sync::Arc;

use crate::State;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::helpers::{active_identity_id, sanitize_text, validate_hex};
use crate::state::AppState;
use ratspeak_api::messaging::{PaperAdded, PaperCreated, PaperPreview, PaperUri};
use ratspeak_runtime::paper::{self, PaperError};

pub use ratspeak_runtime::paper::normalize_paper_uri;

fn paper_error(error: PaperError) -> AppError {
    AppError::new(error.code(), error.message())
}

/// Learn the sender's key from a saved contact card so its signature can be
/// checked; the URI itself is never trusted for that key.
async fn hydrate_paper_sender(state: &AppState, uri: &str) {
    if let Ok(source) = paper::paper_source_hash(state, uri) {
        crate::commands::shared::hydrate_contact_identity_for_send(state, &source).await;
    }
}

#[ratspeak_host_macros::command(contract = ratspeak_api::messaging::CreatePaperMessage)]
pub async fn create_paper_message(
    state: State<'_, Arc<AppState>>,
    dest_hash: String,
    content: String,
    title: Option<String>,
    thread: Option<String>,
) -> AppResult<PaperCreated> {
    let dest_hash = sanitize_text(&dest_hash, 128).to_ascii_lowercase();
    let thread = crate::commands::messaging::parse_conversation_thread(thread.as_deref())?;
    if !validate_hex(&dest_hash, 32, 32) {
        return Err(paper_error(PaperError::InvalidDestination));
    }
    let content = content.trim();
    if content.is_empty() {
        return Err(paper_error(PaperError::Empty));
    }
    let title = sanitize_text(title.as_deref().unwrap_or(""), 256);
    crate::commands::shared::hydrate_contact_identity_for_send(&state, &dest_hash).await;
    let created = paper::create_paper_message(&state, &dest_hash, content, &title, &thread)
        .await
        .map_err(paper_error)?;
    let uri_chars = created.paper_uri.chars().count();
    Ok(PaperCreated {
        message: created.message,
        paper_uri: created.paper_uri,
        uri_chars,
    })
}

#[ratspeak_host_macros::command(contract = ratspeak_api::messaging::GetPaperUri)]
pub async fn get_paper_uri(
    state: State<'_, Arc<AppState>>,
    message_id: String,
) -> AppResult<PaperUri> {
    let message_id = sanitize_text(&message_id, 128).to_ascii_lowercase();
    if !validate_hex(&message_id, 64, 64) {
        return Err(paper_error(PaperError::NotFound));
    }
    let identity_id = active_identity_id(&state);
    let paper_uri = db::spawn_db(state.db.clone(), move |p| {
        db::get_paper_uri(&p, &message_id, &identity_id)
    })
    .await
    .map_err(|_| paper_error(PaperError::Storage))?
    .ok_or_else(|| paper_error(PaperError::NotFound))?;
    Ok(PaperUri { paper_uri })
}

#[ratspeak_host_macros::command(contract = ratspeak_api::messaging::PreviewPaperMessage)]
pub async fn preview_paper_message(
    state: State<'_, Arc<AppState>>,
    uri: String,
) -> AppResult<PaperPreview> {
    hydrate_paper_sender(&state, &uri).await;
    paper::preview_paper_message(&state, &uri)
        .await
        .map_err(paper_error)
}

#[ratspeak_host_macros::command(contract = ratspeak_api::messaging::AddPaperMessage)]
pub async fn add_paper_message(
    state: State<'_, Arc<AppState>>,
    uri: String,
) -> AppResult<PaperAdded> {
    hydrate_paper_sender(&state, &uri).await;
    paper::add_paper_message(&state, &uri)
        .await
        .map_err(paper_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_long_errors_name_the_overage_for_the_frontend() {
        let error = paper_error(PaperError::TooLong { overage_chars: 42 });
        assert_eq!(error.code, "paper_too_long");
        assert!(error.message.contains("42 characters"));
        assert_eq!(paper_error(PaperError::NotForYou).code, "paper_not_for_you");
    }
}
