//! Chat, contact, group, receipt, and app-state mutation event handlers.

use std::time::Instant;

use tracing::warn;
use whatsapp_rust::prelude::Event;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::types::events::{MarkChatAsReadUpdate, PresenceUpdate, Receipt};
use whatsapp_rust::wacore::types::presence::{PresenceStatus, ReceiptType};

use super::ProtocolEventContext;
use crate::domain::jid::extract_phone;
use crate::domain::models::PresenceState;
use crate::storage::sqlite::{UpsertChat, UpsertContact};

pub(in crate::adapters::whatsapp_native) fn handle_state_event(
    event: &Event,
    ctx: &ProtocolEventContext,
) {
    if let Event::Presence(update) = event {
        handle_presence(update, ctx);
        return;
    }
    if handle_contact_and_group_event(event, ctx) {
        return;
    }
    if handle_chat_flag_event(event, ctx) {
        return;
    }
    handle_message_and_clear_event(event, ctx);
}

fn handle_presence(update: &PresenceUpdate, ctx: &ProtocolEventContext) {
    ctx.health.record_event("presence");
    let state = match update.status {
        PresenceStatus::Available => PresenceState::Available,
        PresenceStatus::Unavailable => PresenceState::Unavailable,
        _ => PresenceState::Unknown,
    };
    let last_seen = update
        .last_seen
        .and_then(|ts| chrono::DateTime::from_timestamp(ts.as_secs(), 0));
    ctx.presence
        .record_event(&update.from.to_string(), state, last_seen, Instant::now());
}

fn handle_contact_and_group_event(event: &Event, ctx: &ProtocolEventContext) -> bool {
    match event {
        Event::ContactUpdate(cu) => {
            ctx.health.record_event("contact_update");
            let jid_str = cu.jid.to_string();
            log_store_err(
                ctx.store.upsert_contact(UpsertContact {
                    jid: &jid_str,
                    phone: &extract_phone(&jid_str),
                    push_name: None,
                    full_name: cu.action.full_name.as_deref(),
                }),
                "upsert contact update",
            );
            true
        }
        Event::GroupUpdate(gu) => {
            ctx.health.record_event("group_update");
            if let GroupNotificationAction::Subject { subject, .. } = &*gu.action {
                let group_jid = gu.group_jid.to_string();
                log_store_err(
                    ctx.store.upsert_chat(UpsertChat {
                        jid: &group_jid,
                        name: Some(subject),
                        last_message_time: None,
                    }),
                    "update group subject",
                );
            }
            true
        }
        Event::ContactUpdated(_) => {
            ctx.health.record_event("contact_updated");
            true
        }
        _ => false,
    }
}

fn handle_chat_flag_event(event: &Event, ctx: &ProtocolEventContext) -> bool {
    match event {
        Event::Receipt(receipt) => handle_receipt(receipt, ctx),
        Event::MarkChatAsReadUpdate(u) => handle_mark_chat_as_read(u, ctx),
        Event::ArchiveUpdate(u) => {
            ctx.health.record_event("archive_update");
            log_store_err(
                ctx.store
                    .set_chat_archived(&u.jid.to_string(), u.action.archived.unwrap_or(false)),
                "archive update",
            );
        }
        Event::PinUpdate(u) => {
            ctx.health.record_event("pin_update");
            log_store_err(
                ctx.store
                    .set_chat_pinned(&u.jid.to_string(), u.action.pinned.unwrap_or(false)),
                "pin update",
            );
        }
        Event::MuteUpdate(u) => {
            ctx.health.record_event("mute_update");
            let mute_until = if u.action.muted.unwrap_or(false) {
                Some(u.action.mute_end_timestamp.unwrap_or(i64::MAX))
            } else {
                None
            };
            log_store_err(
                ctx.store.set_chat_muted(&u.jid.to_string(), mute_until),
                "mute update",
            );
        }
        Event::LockChatUpdate(u) => {
            ctx.health.record_event("lock_chat_update");
            log_store_err(
                ctx.store
                    .set_chat_locked(&u.jid.to_string(), u.action.locked.unwrap_or(false)),
                "lock chat update",
            );
        }
        _ => return false,
    }
    true
}

fn handle_message_and_clear_event(event: &Event, ctx: &ProtocolEventContext) {
    match event {
        Event::StarUpdate(u) => {
            ctx.health.record_event("star_update");
            log_store_err(
                ctx.store.set_message_starred(
                    &u.chat_jid.to_string(),
                    &u.message_id,
                    u.action.starred.unwrap_or(false),
                ),
                "star update",
            );
        }
        Event::DeleteMessageForMeUpdate(u) => {
            ctx.health.record_event("delete_message_for_me");
            log_store_err(
                ctx.store
                    .delete_message_local(&u.chat_jid.to_string(), &u.message_id),
                "delete message for me update",
            );
        }
        Event::ClearChatUpdate(u) => {
            ctx.health.record_event("clear_chat_update");
            log_store_err(
                ctx.store
                    .clear_chat_local(&u.jid.to_string(), u.delete_starred),
                "clear chat update",
            );
        }
        Event::DeleteChatUpdate(u) => {
            ctx.health.record_event("delete_chat_update");
            log_store_err(
                ctx.store.delete_chat_local(&u.jid.to_string()),
                "delete chat update",
            );
        }
        _ => {}
    }
}

fn handle_receipt(receipt: &Receipt, ctx: &ProtocolEventContext) {
    ctx.health.record_event("receipt");
    let is_own_read = matches!(
        receipt.r#type,
        ReceiptType::ReadSelf | ReceiptType::PlayedSelf
    ) || (matches!(receipt.r#type, ReceiptType::Read | ReceiptType::Played)
        && receipt.source.is_from_me);
    if is_own_read {
        log_store_err(
            ctx.store
                .clear_chat_unread(&receipt.source.chat.to_string()),
            "clear chat unread on receipt",
        );
    }
}

fn handle_mark_chat_as_read(u: &MarkChatAsReadUpdate, ctx: &ProtocolEventContext) {
    ctx.health.record_event("mark_chat_as_read");
    let jid = u.jid.to_string();
    if u.action.read.unwrap_or(true) {
        log_store_err(ctx.store.clear_chat_unread(&jid), "mark chat as read");
    } else {
        log_store_err(
            ctx.store.set_chat_marked_as_unread(&jid, true),
            "mark chat as unread",
        );
    }
}

fn log_store_err<T>(result: crate::error::AppResult<T>, op: &str) {
    if let Err(err) = result {
        warn!(%err, op, "failed applying protocol state event to store");
    }
}
