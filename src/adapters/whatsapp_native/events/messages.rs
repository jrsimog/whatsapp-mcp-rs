//! Inbound live message batch persistence, interactive metadata storage, and scoped webhooks.

use chrono::{DateTime, Utc};
use tracing::{error, warn};
use whatsapp_rust::wacore::types::events::{InboundMessage, MessageBatch};
use whatsapp_rust::waproto::whatsapp as wa;

use super::{ProtocolEventContext, collect_lid_pair, is_webhook_allowed, ts_to_datetime};
use crate::adapters::whatsapp_native::extractor::{
    ExtractedEvent, ExtractedMessageFields, extract_message_payload,
};
use crate::domain::jid::extract_phone;
use crate::storage::sqlite::{
    SqliteMessageStore, StoredEvent, StoredPoll, StoredPollVote, UpsertContact, UpsertMessage,
};

pub(super) fn handle_messages_batch(batch: &MessageBatch, ctx: &ProtocolEventContext) {
    ctx.health.record_event("messages");
    let mut records = Vec::with_capacity(batch.len());
    let mut lid_pairs: Vec<(String, String)> = Vec::new();

    for item in batch.iter() {
        process_single_message(item, ctx, &mut records, &mut lid_pairs);
    }

    if !lid_pairs.is_empty()
        && let Err(err) = ctx.store.upsert_lid_mappings_batch(&lid_pairs)
    {
        warn!(%err, "failed persisting LID mappings from message batch");
    }
    if let Err(err) = ctx.store.upsert_messages_batch_with_unread(&records, true) {
        error!("failed persisting inbound message batch: {err}");
    }
    emit_message_webhooks(ctx, &records);
}

fn process_single_message(
    item: &InboundMessage,
    ctx: &ProtocolEventContext,
    records: &mut Vec<UpsertMessage>,
    lid_pairs: &mut Vec<(String, String)>,
) {
    let chat_jid = item.info.source.chat.to_string();
    let sender_str = item.info.source.sender.to_string();
    collect_lid_pair(&sender_str, item.info.source.sender_alt.as_ref(), lid_pairs);
    collect_lid_pair(
        &chat_jid,
        item.info.source.recipient_alt.as_ref(),
        lid_pairs,
    );

    let ts = ts_to_datetime(item.info.timestamp.as_secs());
    if !item.info.push_name.is_empty()
        && let Err(err) = ctx.store.upsert_contact(UpsertContact {
            jid: &sender_str,
            phone: &extract_phone(&sender_str),
            push_name: Some(item.info.push_name.as_str()),
            full_name: None,
        })
    {
        warn!(%err, sender = %sender_str, "failed upserting inbound contact");
    }

    persist_interactive_metadata(
        &ctx.store,
        &chat_jid,
        &item.info.id,
        &sender_str,
        ts,
        &item.message,
    );
    apply_extracted_event(
        &ctx.store,
        item,
        &chat_jid,
        &sender_str,
        ts,
        extract_message_payload(&item.message),
        records,
    );
}

fn apply_extracted_event(
    store: &SqliteMessageStore,
    item: &InboundMessage,
    chat_jid: &str,
    sender_str: &str,
    ts: DateTime<Utc>,
    extracted: ExtractedEvent,
    records: &mut Vec<UpsertMessage>,
) {
    match extracted {
        ExtractedEvent::Message(fields) => {
            records.push(upsert_from_fields(
                &item.info.id,
                chat_jid,
                None,
                sender_str,
                item.info.source.is_from_me,
                ts,
                fields,
            ));
        }
        ExtractedEvent::Reaction {
            target_id,
            target_chat_jid,
            emoji,
        } => {
            let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.to_string());
            if let Err(err) =
                store.upsert_reaction(&target_chat, &target_id, sender_str, &emoji, ts)
            {
                warn!("failed storing inbound reaction: {err}");
            }
        }
        ExtractedEvent::Edit {
            target_id,
            target_chat_jid,
            new_content,
        } => {
            let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.to_string());
            if let Err(err) = store.apply_message_edit(&target_chat, &target_id, &new_content) {
                warn!("failed applying inbound edit: {err}");
            }
        }
        ExtractedEvent::Revoke {
            target_id,
            target_chat_jid,
        } => {
            let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.to_string());
            if let Err(err) = store.mark_message_deleted(&target_chat, &target_id) {
                warn!("failed applying inbound revoke: {err}");
            }
        }
    }
}

fn emit_message_webhooks(ctx: &ProtocolEventContext, records: &[UpsertMessage]) {
    let Some(ref wh) = ctx.webhooks else {
        return;
    };
    let include_content = wh.include_content();
    for rec in records {
        let extra_lock: &[&str] = if rec.is_from_me || rec.chat_jid.ends_with("@g.us") {
            &[]
        } else {
            &[rec.sender.as_str()]
        };
        if !is_webhook_allowed(ctx, &rec.chat_jid, extra_lock, &[]) {
            continue;
        }
        let mut payload = serde_json::json!({
            "id": rec.id,
            "chat_jid": rec.chat_jid,
            "sender": rec.sender,
            "is_from_me": rec.is_from_me,
            "timestamp": rec.timestamp.to_rfc3339(),
            "media_type": rec.media_type,
        });
        if include_content && let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "content".to_string(),
                serde_json::Value::String(rec.content.clone()),
            );
        }
        wh.emit("message", payload);
    }
}

pub(super) fn persist_interactive_metadata(
    store: &SqliteMessageStore,
    chat_jid: &str,
    message_id: &str,
    sender_jid: &str,
    timestamp: DateTime<Utc>,
    msg: &wa::Message,
) {
    let secret = msg
        .message_context_info
        .as_option()
        .and_then(|c| c.message_secret.as_deref());

    let poll_creation = msg
        .poll_creation_message
        .as_option()
        .or_else(|| msg.poll_creation_message_v2.as_option())
        .or_else(|| msg.poll_creation_message_v3.as_option());
    if let (Some(poll), Some(sec)) = (poll_creation, secret)
        && sec.len() == 32
        && let Err(err) = store.upsert_poll(&StoredPoll {
            message_id: message_id.to_string(),
            chat_jid: chat_jid.to_string(),
            creator_jid: sender_jid.to_string(),
            question: poll.name.as_deref().unwrap_or("").to_string(),
            options: poll
                .options
                .iter()
                .filter_map(|o| o.option_name.clone())
                .collect(),
            message_secret: sec.to_vec(),
            selectable_count: poll.selectable_options_count.unwrap_or(1),
            timestamp,
        })
    {
        warn!(%err, message_id, "failed storing poll metadata");
    }

    if let Some(update) = msg.poll_update_message.as_option()
        && let Some(key) = update.poll_creation_message_key.as_option()
        && let Some(poll_id) = key.id.as_deref()
        && let Some(vote) = update.vote.as_option()
        && let (Some(payload), Some(iv)) = (vote.enc_payload.as_deref(), vote.enc_iv.as_deref())
    {
        let target_chat = key.remote_jid.as_deref().unwrap_or(chat_jid);
        if let Err(err) = store.upsert_poll_vote(&StoredPollVote {
            poll_message_id: poll_id.to_string(),
            chat_jid: target_chat.to_string(),
            voter_jid: sender_jid.to_string(),
            enc_payload: payload.to_vec(),
            enc_iv: iv.to_vec(),
            timestamp,
        }) {
            warn!(%err, poll_id, "failed storing poll vote");
        }
    }

    if let (Some(ev), Some(sec)) = (msg.event_message.as_option(), secret)
        && sec.len() == 32
        && let Err(err) = store.upsert_event(&StoredEvent {
            message_id: message_id.to_string(),
            chat_jid: chat_jid.to_string(),
            creator_jid: sender_jid.to_string(),
            name: ev.name.as_deref().unwrap_or("").to_string(),
            message_secret: sec.to_vec(),
            timestamp,
        })
    {
        warn!(%err, message_id, "failed storing event metadata");
    }
}

pub(super) fn upsert_from_fields(
    id: &str,
    chat_jid: &str,
    chat_name: Option<String>,
    sender: &str,
    is_from_me: bool,
    timestamp: DateTime<Utc>,
    fields: ExtractedMessageFields,
) -> UpsertMessage {
    UpsertMessage {
        id: id.to_string(),
        chat_jid: chat_jid.to_string(),
        chat_name,
        sender: sender.to_string(),
        content: fields.content,
        timestamp,
        is_from_me,
        media_type: fields.media_type,
        filename: fields.filename,
        mime_type: fields.mime_type,
        quoted_message_id: fields.quoted_message_id,
        is_edited: false,
        is_deleted: false,
        is_forwarded: fields.is_forwarded,
        direct_path: fields.direct_path,
        media_url: fields.media_url,
        media_key: fields.media_key,
        file_sha256: fields.file_sha256,
        file_enc_sha256: fields.file_enc_sha256,
        file_length: fields.file_length,
        sticker_audio: fields.sticker_audio,
    }
}
