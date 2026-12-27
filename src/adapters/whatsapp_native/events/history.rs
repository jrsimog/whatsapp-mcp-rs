//! Background blocking importer for WhatsApp `HistorySync` snapshots.

use std::path::Path;

use chrono::Utc;
use tracing::{error, warn};
use whatsapp_rust::wacore::types::events::LazyHistorySync;
use whatsapp_rust::waproto::whatsapp as wa;

use super::messages::{persist_interactive_metadata, upsert_from_fields};
use super::{ProtocolEventContext, ts_to_datetime, ts_to_opt};
use crate::adapters::whatsapp_native::extractor::{ExtractedEvent, extract_message_payload};
use crate::domain::chat_lock::{CHAT_LOCK_META_KEY, StoredSecretCode};
use crate::domain::jid::extract_phone;
use crate::storage::sqlite::{
    ChatStatePatch, SqliteMessageStore, UpsertChat, UpsertContact, UpsertMessage,
};

pub(super) fn handle_history_sync(lazy: &LazyHistorySync, ctx: &ProtocolEventContext) {
    ctx.health.record_event("history_sync");
    let lazy_cloned = lazy.clone();
    let store_cloned = ctx.store.clone();
    let session_db_cloned = ctx.session_db_path.clone();
    tokio::task::spawn_blocking(move || {
        let Some(hs) = lazy_cloned.get() else {
            return;
        };
        import_history_sync_snapshot(&store_cloned, hs, &session_db_cloned);
    });
}

fn import_history_sync_snapshot(
    store: &SqliteMessageStore,
    hs: &wa::HistorySync,
    session_db_path: &Path,
) {
    if let Some(cls) = hs
        .global_settings
        .as_option()
        .and_then(|g| g.chat_lock_settings.as_option())
        && let Some(verifier) = StoredSecretCode::from_wa_settings(cls)
        && let Ok(serialized) = serde_json::to_string(&verifier)
        && let Err(err) = store.set_metadata(CHAT_LOCK_META_KEY, &serialized)
    {
        warn!(%err, "failed storing chat lock settings from history sync");
    }

    let lid_pairs: Vec<(String, String)> = hs
        .phone_number_to_lid_mappings
        .iter()
        .filter_map(|m| match (m.lid_jid.as_deref(), m.pn_jid.as_deref()) {
            (Some(lid), Some(pn)) => Some((lid.to_string(), pn.to_string())),
            _ => None,
        })
        .collect();
    if !lid_pairs.is_empty()
        && let Err(err) = store.upsert_lid_mappings_batch(&lid_pairs)
    {
        warn!(%err, "failed persisting history sync LID mappings");
    }

    for p in &hs.pushnames {
        if let Some(id) = p.id.as_deref()
            && let Err(err) = store.upsert_contact(UpsertContact {
                jid: id,
                phone: &extract_phone(id),
                push_name: p.pushname.as_deref(),
                full_name: None,
            })
        {
            warn!(%err, id, "failed persisting history sync pushname");
        }
    }

    for conv in &hs.conversations {
        sync_history_conversation(store, conv);
    }

    if let Err(err) = store.sync_lid_mappings_from_session_db(session_db_path) {
        warn!(%err, "failed post-history LID sync from session.db");
    }
}

fn sync_history_conversation(store: &SqliteMessageStore, conv: &wa::Conversation) {
    if let (Some(lid), Some(pn)) = (conv.lid_jid.as_deref(), conv.pn_jid.as_deref())
        && let Err(err) = store.upsert_lid_mapping(lid, pn)
    {
        warn!(%err, "failed persisting conversation LID mapping");
    }
    let chat_name = conv.name.as_deref().or(conv.display_name.as_deref());
    let last_time = conv
        .conversation_timestamp
        .and_then(|s| ts_to_opt(s as i64));
    if let Err(err) = store.upsert_chat(UpsertChat {
        jid: &conv.id,
        name: chat_name,
        last_message_time: last_time,
    }) {
        warn!(%err, chat_jid = %conv.id, "failed upserting history sync chat");
    }
    if let Err(err) = store.upsert_chat_state(
        &conv.id,
        &ChatStatePatch {
            unread_count: conv.unread_count,
            marked_as_unread: conv.marked_as_unread,
            is_archived: conv.archived,
            is_pinned: conv.pinned.map(|p| p > 0),
            mute_until: conv
                .mute_end_time
                .map(|m| if m > 0 { Some(m as i64) } else { None }),
            is_locked: conv.locked,
        },
    ) {
        warn!(%err, chat_jid = %conv.id, "failed upserting history sync chat state");
    }

    let mut batch = Vec::with_capacity(conv.messages.len());
    for hs_msg in &conv.messages {
        sync_history_message(store, &conv.id, chat_name, hs_msg, &mut batch);
    }
    if let Err(err) = store.upsert_messages_batch(&batch) {
        error!("failed persisting history sync batch: {err}");
    }
}

fn sync_history_message(
    store: &SqliteMessageStore,
    conv_id: &str,
    chat_name: Option<&str>,
    hs_msg: &wa::HistorySyncMsg,
    batch: &mut Vec<UpsertMessage>,
) {
    let Some(web_msg) = hs_msg.message.as_option() else {
        return;
    };
    let Some(key) = web_msg.key.as_option() else {
        return;
    };
    let Some(id) = key.id.as_deref() else {
        return;
    };
    let Some(msg) = web_msg.message.as_option() else {
        return;
    };
    let chat_jid = key.remote_jid.as_deref().unwrap_or(conv_id).to_string();
    let is_from_me = key.from_me.unwrap_or(false);
    let sender = if is_from_me {
        "me".to_string()
    } else {
        web_msg
            .participant
            .clone()
            .or_else(|| key.participant.clone())
            .unwrap_or_else(|| chat_jid.clone())
    };
    let ts = web_msg
        .message_timestamp
        .map(|s| ts_to_datetime(s as i64))
        .unwrap_or_else(Utc::now);

    persist_interactive_metadata(store, &chat_jid, id, &sender, ts, msg);
    match extract_message_payload(msg) {
        ExtractedEvent::Message(fields) => batch.push(upsert_from_fields(
            id,
            &chat_jid,
            chat_name.map(str::to_string),
            &sender,
            is_from_me,
            ts,
            fields,
        )),
        ExtractedEvent::Reaction {
            target_id,
            target_chat_jid,
            emoji,
        } => {
            let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.clone());
            if let Err(err) = store.upsert_reaction(&target_chat, &target_id, &sender, &emoji, ts) {
                warn!(%err, "failed storing history sync reaction");
            }
        }
        ExtractedEvent::Edit {
            target_id,
            target_chat_jid,
            new_content,
        } => {
            let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.clone());
            if let Err(err) = store.apply_message_edit(&target_chat, &target_id, &new_content) {
                warn!(%err, "failed applying history sync edit");
            }
        }
        ExtractedEvent::Revoke {
            target_id,
            target_chat_jid,
        } => {
            let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.clone());
            if let Err(err) = store.mark_message_deleted(&target_chat, &target_id) {
                warn!(%err, "failed applying history sync revoke");
            }
        }
    }
}
