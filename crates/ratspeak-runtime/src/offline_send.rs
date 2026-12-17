//! Sends written while Ratspeak Core is off. The offline host has no router
//! and no key: it writes the message's history row and outbox record, and
//! the next full host's outbox resume sends it, signed and stamped there.
//! The record keeps only the parts a message's id hashes, so the draft is
//! sealed here with a blank signature that never leaves this process.

use std::path::Path;

use lxmf_core::message_api::{DeliveryMethod, LxMessageDraft, SignedLxMessage};

use crate::lxmf::{DeliveryPreference, DeliveryProfile, RatspeakChatExtension};
use ratspeak_db::{self as db, DbPool};

/// What `lxmf_step`'s `waiting` carries for a message the offline host kept.
pub const WAITING_REASON: &str = "core_off";

/// A message to keep until Ratspeak Core is on.
pub struct OfflineSend<'a> {
    pub dest_hash_hex: &'a str,
    pub content: &'a str,
    pub title: &'a str,
    pub preference: DeliveryPreference,
    pub client_msg_id: Option<&'a str>,
    pub renderer: Option<u8>,
    pub thread: &'a str,
    pub reply: Option<(&'a str, &'a str)>,
    /// LRGP's native fields, for a game move.
    pub lrgp_fields: Option<&'a std::collections::HashMap<u8, rmpv::Value>>,
    pub attachment: Option<OfflineAttachment<'a>>,
}

/// A staged file the message carries, moved into the identity's files folder.
pub struct OfflineAttachment<'a> {
    pub file_name: &'a str,
    pub staged_path: &'a Path,
    pub is_image: bool,
    pub image_mime: &'a str,
}

/// Why an offline send was not kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfflineSendError {
    Invalid,
    TooLarge,
    Storage,
}

/// The identity's files folder, created if needed.
fn files_dir(ratspeak_dir: &Path, identity_id: &str) -> std::io::Result<std::path::PathBuf> {
    let dir = crate::lxmf::identity_files_dir(ratspeak_dir, identity_id);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Keep `send` for `identity_id` (whose address is `source_hex`) under the
/// profile's `.ratspeak` folder; its id.
pub fn queue(
    db_pool: &DbPool,
    ratspeak_dir: &Path,
    identity_id: &str,
    source_hex: &str,
    send: OfflineSend<'_>,
) -> Result<String, OfflineSendError> {
    let hash = |hex_text: &str| -> Result<[u8; 16], OfflineSendError> {
        hex::decode(hex_text)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or(OfflineSendError::Invalid)
    };
    let destination = hash(send.dest_hash_hex)?;
    let source = hash(source_hex)?;
    let method = match send.preference {
        DeliveryPreference::Propagated => DeliveryMethod::Propagated,
        DeliveryPreference::Opportunistic => DeliveryMethod::Opportunistic,
        DeliveryPreference::Auto | DeliveryPreference::Direct => DeliveryMethod::Direct,
    };
    let profile = match (&send.attachment, send.lrgp_fields) {
        (Some(_), _) => DeliveryProfile::Attachment,
        (None, Some(_)) => DeliveryProfile::Lrgp,
        (None, None) => DeliveryProfile::Message,
    };
    let mut draft = LxMessageDraft::new(destination, source, send.title, send.content, method)
        .map_err(|_| OfflineSendError::Invalid)?;
    let mut fields = match send.reply {
        Some((target, preview)) => {
            crate::lxmf::ratspeak_chat_custom_fields(&RatspeakChatExtension::Reply {
                target: target.to_string(),
                preview: preview.to_string(),
                target_sender: None,
            })
            .unwrap_or_default()
        }
        None => Vec::new(),
    };
    fields.extend(send.renderer.map(crate::lxmf::renderer_custom_field));
    fields.extend(crate::lxmf::thread_custom_field(send.thread));
    for (field_id, bytes) in fields {
        if field_id == lxmf_core::constants::FIELD_RENDERER {
            draft.set_msgpack_field(field_id, bytes)
        } else {
            draft.set_field(field_id, bytes)
        }
        .map_err(|_| OfflineSendError::Invalid)?;
    }
    if let Some(lrgp) = send.lrgp_fields {
        crate::lxmf::apply_lrgp_fields_to_message(&mut draft, lrgp)
            .map_err(|_| OfflineSendError::Invalid)?;
    }

    let files = send
        .attachment
        .as_ref()
        .map(|_| files_dir(ratspeak_dir, identity_id))
        .transpose()
        .map_err(|_| OfflineSendError::Storage)?;
    let mut file_bytes = Vec::new();
    if let Some(attachment) = &send.attachment {
        file_bytes =
            std::fs::read(attachment.staged_path).map_err(|_| OfflineSendError::Storage)?;
        if attachment.is_image {
            let format = attachment
                .image_mime
                .rsplit('/')
                .next()
                .filter(|format| !format.is_empty())
                .unwrap_or("png");
            draft.set_image_field(format, &file_bytes)
        } else {
            draft.set_file_attachment_field(attachment.file_name, &file_bytes)
        }
        .map_err(|_| OfflineSendError::Invalid)?;
    }
    let message = seal(draft)?;
    if !crate::lxmf::fits_resource_limit(&message) {
        return Err(OfflineSendError::TooLarge);
    }

    let stored_name = match (&send.attachment, &files) {
        (Some(attachment), Some(files)) => Some(
            crate::lxmf::adopt_staged_attachment_in(
                files,
                attachment.file_name,
                attachment.staged_path,
            )
            .map_err(|_| OfflineSendError::Storage)?,
        ),
        _ => None,
    };
    let resend = match (&send.attachment, &stored_name) {
        (Some(attachment), Some(stored_name)) => crate::outbox::OutboxMessage::referencing(
            &message,
            Some(crate::outbox::StoredFile {
                field: if attachment.is_image {
                    lxmf_core::constants::FIELD_IMAGE
                } else {
                    lxmf_core::constants::FIELD_FILE_ATTACHMENTS
                },
                stored_name,
                bytes: &file_bytes,
            }),
        ),
        _ => crate::outbox::OutboxMessage::of(&message),
    }
    .encode();
    drop(file_bytes);

    let msg_id = hex::encode(message.message_id());
    let timestamp = db::next_conversation_observed_timestamp(
        db_pool,
        send.dest_hash_hex,
        identity_id,
        message.timestamp(),
    );
    let stored = stored_name.as_deref().unwrap_or("");
    let (attachment_name, attachment_stored_name, image_name, image_stored_name) =
        match &send.attachment {
            Some(attachment) if attachment.is_image => ("", "", attachment.file_name, stored),
            Some(attachment) => (attachment.file_name, stored, "", ""),
            None => ("", "", "", ""),
        };
    let (reply_to_id, reply_to_preview) = send.reply.unwrap_or(("", ""));
    let saved = db::save_outbound_message(
        db_pool,
        &db::OutboundMessage {
            msg_id: &msg_id,
            identity_id,
            client_msg_id: send.client_msg_id,
            source: source_hex,
            destination: send.dest_hash_hex,
            content: send.content,
            title: send.title,
            timestamp,
            delivery_method: crate::lxmf::delivery_method_name(method),
            attachment_name,
            attachment_stored_name,
            image_name,
            image_stored_name,
            reply_to_id,
            reply_to_preview,
            renderer: send.renderer,
            thread: send.thread,
            resend: db::Resend {
                preference: send.preference.as_str(),
                profile: profile.as_str(),
                message: &resend,
            },
            ..db::OutboundMessage::default()
        },
    );
    if saved.is_err() {
        if let (Some(files), Some(stored_name)) = (&files, &stored_name) {
            let _ = std::fs::remove_file(files.join(stored_name));
        }
        return Err(OfflineSendError::Storage);
    }
    Ok(msg_id)
}

/// The draft as a message whose id and parts are final. Its blank signature
/// is never sent: the outbox keeps the parts, and the full host signs them.
fn seal(draft: LxMessageDraft) -> Result<SignedLxMessage, OfflineSendError> {
    draft
        .sign_with(|_| Ok::<_, std::convert::Infallible>([0; 64]))
        .map_err(|_| OfflineSendError::Invalid)
}
