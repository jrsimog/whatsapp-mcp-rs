use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use chrono::{DateTime, TimeZone, Utc};
use tracing::{error, info, warn};
use whatsapp_rust::prelude::{Client, Event, Jid};
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::types::call::CallAction;
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::waproto::whatsapp as wa;

use super::extractor::{ExtractedEvent, ExtractedMessageFields, extract_message_payload};
use crate::config::QrMode;
use crate::domain::browser::{BrowserChoice, open_browser_window};
use crate::domain::chat_lock::{CHAT_LOCK_META_KEY, StoredSecretCode};
use crate::domain::jid::extract_phone;
use crate::domain::models::CallRecord;
use crate::domain::pairing::PairingHub;
use crate::domain::protocol::ProtocolHealth;
use crate::domain::qr::{
    CLEAR_TERMINAL_AND_SCROLLBACK, format_connected_banner, render_compact_qr,
    style_ok_banner_for_tty, style_qr_for_tty,
};
use crate::domain::webhooks::WebhookDispatcher;
use crate::storage::sqlite::{
    ChatStatePatch, SqliteMessageStore, StoredEvent, StoredPoll, StoredPollVote, UpsertChat,
    UpsertContact, UpsertMessage,
};

pub(super) struct ProtocolEventContext {
    pub(super) health: ProtocolHealth,
    pub(super) store: SqliteMessageStore,
    pub(super) pairing: Arc<PairingHub>,
    pub(super) qr_mode: QrMode,
    pub(super) browser: BrowserChoice,
    pub(super) browser_bin: Option<PathBuf>,
    pub(super) browser_base_url: String,
    pub(super) session_db_path: PathBuf,
    pub(super) stealth_presence: bool,
    pub(super) auto_reject_calls: bool,
    pub(super) active_calls: Arc<RwLock<HashMap<String, (Jid, Jid)>>>,
    pub(super) qr_visible: AtomicBool,
    pub(super) webhooks: Option<WebhookDispatcher>,
}

fn cache_active_call(
    slot: &RwLock<HashMap<String, (Jid, Jid)>>,
    call_id: &str,
    peer: Jid,
    creator: Jid,
) {
    let mut guard = slot.write().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 128 {
        guard.clear();
    }
    guard.insert(call_id.to_string(), (peer, creator));
}

fn clear_active_call(slot: &RwLock<HashMap<String, (Jid, Jid)>>, call_id: &str) {
    let mut guard = slot.write().unwrap_or_else(|e| e.into_inner());
    guard.remove(call_id);
}

fn emit_connection_webhook(webhooks: Option<&WebhookDispatcher>, state: &str, detail: &str) {
    if let Some(wh) = webhooks {
        wh.emit(
            "connection",
            serde_json::json!({
                "state": state,
                "detail": detail,
            }),
        );
    }
}

pub(super) async fn handle_protocol_event(
    event: &Event,
    client: &Arc<Client>,
    ctx: &ProtocolEventContext,
) {
    let health = &ctx.health;
    let store = &ctx.store;
    let pairing = &ctx.pairing;
    let qr_mode = ctx.qr_mode;
    let browser_base_url = ctx.browser_base_url.as_str();
    let session_db_path = ctx.session_db_path.as_path();
    let qr_visible = &ctx.qr_visible;
    match event {
        Event::Connected(conn) => {
            let fallback = conn.app_version_fallback.is_some();
            if let Some(fb) = &conn.app_version_fallback {
                warn!(?fb.version, ?fb.reason, "connected using WA version fallback");
            } else {
                info!("connected to WhatsApp Web");
            }
            if ctx.stealth_presence
                && let Err(err) = client.presence().set_unavailable().await
            {
                warn!(%err, "failed sending stealth unavailable presence on connect");
            }
            let current_jid = health
                .snapshot()
                .connected_jid
                .or_else(|| SqliteMessageStore::read_own_pn_from_session_db(session_db_path));
            let current_lid = health
                .snapshot()
                .connected_lid
                .or_else(|| SqliteMessageStore::read_own_lid_from_session_db(session_db_path));
            let _ = store.sync_lid_mappings_from_session_db(session_db_path);
            pairing.mark_connected(current_jid.clone());
            if qr_visible.swap(false, Ordering::SeqCst) {
                clear_qr_and_print_banner(current_jid.as_deref());
            }
            health.mark_connected(current_jid.clone(), fallback);
            health.set_connected_lid(current_lid);
            health.update_session_health(SqliteMessageStore::read_session_health_from_session_db(
                session_db_path,
            ));
            if let Some(ref wh) = ctx.webhooks {
                wh.emit(
                    "connection",
                    serde_json::json!({
                        "state": "connected",
                        "jid": current_jid,
                        "fallback_version": fallback,
                    }),
                );
            }
        }
        Event::PairSuccess(pair) => {
            let jid_str = pair.id.to_non_ad().to_string();
            let lid_str = pair.lid.to_non_ad().to_string();
            if lid_str.ends_with("@lid") && jid_str.ends_with("@s.whatsapp.net") {
                let _ = store.upsert_lid_mapping(&lid_str, &jid_str);
            }
            info!(jid = %jid_str, lid = %lid_str, "device pairing succeeded");
            pairing.mark_connected(Some(jid_str.clone()));
            if qr_visible.swap(false, Ordering::SeqCst) {
                clear_qr_and_print_banner(Some(&jid_str));
            }
            health.mark_connected(Some(jid_str), false);
            if lid_str.ends_with("@lid") {
                health.set_connected_lid(Some(lid_str));
            }
        }
        Event::PairingQrCode(qr) => {
            health.mark_awaiting_qr();
            qr_visible.store(true, Ordering::SeqCst);
            let timeout_secs = qr.timeout.as_secs();

            match qr_mode {
                QrMode::Web => match pairing.publish_qr(&qr.code, timeout_secs) {
                    Ok((token, is_first)) => {
                        let url = format!(
                            "{}/qr?token={token}",
                            browser_base_url.trim_end_matches('/')
                        );
                        if is_first {
                            eprintln!(
                                "Abre esta ventana de vinculación (enlace de un solo uso y socket exclusivo):\n  {url}"
                            );
                            match open_browser_window(
                                &url,
                                380,
                                520,
                                ctx.browser,
                                ctx.browser_bin.as_deref(),
                            ) {
                                Ok(launched) => {
                                    info!(browser = %launched, "opened pairing QR window");
                                }
                                Err(err) => {
                                    warn!(
                                        "no se pudo abrir navegador automáticamente ({err}); abre la URL manualmente"
                                    );
                                }
                            }
                        }
                    }
                    Err(err) => {
                        warn!("failed preparing SVG pairing QR: {err}");
                    }
                },
                QrMode::Terminal => {
                    let is_tty = std::io::stderr().is_terminal();
                    if is_tty {
                        eprint!("{CLEAR_TERMINAL_AND_SCROLLBACK}");
                    }
                    eprintln!(
                        "Escanea este QR en WhatsApp -> Dispositivos vinculados (expira en {timeout_secs}s):"
                    );
                    match render_compact_qr(&qr.code) {
                        Ok(compact) => {
                            if is_tty {
                                eprintln!("{}", style_qr_for_tty(&compact));
                            } else {
                                eprintln!("{compact}");
                            }
                        }
                        Err(err) => {
                            warn!("failed rendering compact QR: {err}; raw code: {}", qr.code);
                        }
                    }
                }
                QrMode::None => {
                    info!(timeout_secs, "pairing QR received (--qr-mode none)");
                }
            }
        }
        Event::PairingQrCodesExhausted(_) => {
            pairing.mark_expired();
            if qr_visible.swap(false, Ordering::SeqCst) {
                if qr_mode == QrMode::Terminal && std::io::stderr().is_terminal() {
                    eprint!("{CLEAR_TERMINAL_AND_SCROLLBACK}");
                }
                eprintln!("[INFO] Tiempo de QR agotado. Esperando reconexión o nuevo código...");
            }
        }
        Event::PairingCode(code) => {
            health.mark_awaiting_pair_code(&code.code);
            eprintln!(
                "\n=== WhatsApp Pair Code: {} (expires in {}s) ===\n",
                code.code,
                code.timeout.as_secs()
            );
        }
        Event::Disconnected(disc) => {
            let detail = format!("{:?}", disc.reason);
            health.mark_reconnecting(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "disconnected", &detail);
        }
        Event::ClientOutdated(_) => {
            let detail = "server rejected client version as outdated";
            health.mark_client_outdated(detail);
            emit_connection_webhook(ctx.webhooks.as_ref(), "client_outdated", detail);
        }
        Event::LoggedOut(lo) => {
            let detail = format!("reason={:?}, on_connect={}", lo.reason, lo.on_connect);
            health.mark_logged_out(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "logged_out", &detail);
        }
        Event::TemporaryBan(ban) => {
            let detail = format!("{}, expires in {}s", ban.code, ban.expire.as_secs());
            health.mark_temporary_ban(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "temporary_ban", &detail);
        }
        Event::StreamReplaced(_) => {
            let detail = "another client stream replaced this session";
            health.mark_error("stream_replaced", detail);
            emit_connection_webhook(ctx.webhooks.as_ref(), "stream_replaced", detail);
        }
        Event::ConnectFailure(cf) => {
            let detail = format!("{:?}", cf.reason);
            if cf.reason.is_logged_out() {
                health.mark_logged_out(detail.clone());
                emit_connection_webhook(ctx.webhooks.as_ref(), "logged_out", &detail);
            } else {
                health.mark_reconnecting(format!("connect failure: {detail}"));
                emit_connection_webhook(ctx.webhooks.as_ref(), "connect_failure", &detail);
            }
        }
        Event::Messages(batch) => {
            health.record_event("messages");
            let mut records = Vec::with_capacity(batch.len());
            let mut lid_pairs: Vec<(String, String)> = Vec::new();

            for item in batch.iter() {
                let chat_jid = item.info.source.chat.to_string();
                let sender_str = item.info.source.sender.to_string();
                collect_lid_pair(
                    &sender_str,
                    item.info.source.sender_alt.as_ref(),
                    &mut lid_pairs,
                );
                collect_lid_pair(
                    &chat_jid,
                    item.info.source.recipient_alt.as_ref(),
                    &mut lid_pairs,
                );

                let ts = ts_to_datetime(item.info.timestamp.as_secs());
                if !item.info.push_name.is_empty() {
                    let _ = store.upsert_contact(UpsertContact {
                        jid: &sender_str,
                        phone: &extract_phone(&sender_str),
                        push_name: Some(item.info.push_name.as_str()),
                        full_name: None,
                    });
                }

                persist_interactive_metadata(
                    store,
                    &chat_jid,
                    &item.info.id,
                    &sender_str,
                    ts,
                    &item.message,
                );
                match extract_message_payload(&item.message) {
                    ExtractedEvent::Message(fields) => {
                        records.push(upsert_from_fields(
                            &item.info.id,
                            &chat_jid,
                            None,
                            &sender_str,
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
                        let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.clone());
                        if let Err(err) =
                            store.upsert_reaction(&target_chat, &target_id, &sender_str, &emoji, ts)
                        {
                            warn!("failed storing inbound reaction: {err}");
                        }
                    }
                    ExtractedEvent::Edit {
                        target_id,
                        target_chat_jid,
                        new_content,
                    } => {
                        let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.clone());
                        if let Err(err) =
                            store.apply_message_edit(&target_chat, &target_id, &new_content)
                        {
                            warn!("failed applying inbound edit: {err}");
                        }
                    }
                    ExtractedEvent::Revoke {
                        target_id,
                        target_chat_jid,
                    } => {
                        let target_chat = target_chat_jid.unwrap_or_else(|| chat_jid.clone());
                        if let Err(err) = store.mark_message_deleted(&target_chat, &target_id) {
                            warn!("failed applying inbound revoke: {err}");
                        }
                    }
                }
            }

            if !lid_pairs.is_empty() {
                let _ = store.upsert_lid_mappings_batch(&lid_pairs);
            }
            if let Err(err) = store.upsert_messages_batch_with_unread(&records, true) {
                error!("failed persisting inbound message batch: {err}");
            }
            if let Some(ref wh) = ctx.webhooks {
                let include_content = wh.include_content();
                for rec in &records {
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
        }
        Event::HistorySync(lazy) => {
            health.record_event("history_sync");
            let lazy_cloned = (**lazy).clone();
            let store_cloned = store.clone();
            let session_db_cloned = session_db_path.to_path_buf();
            tokio::task::spawn_blocking(move || {
                let Some(hs) = lazy_cloned.get() else {
                    return;
                };

                if let Some(cls) = hs
                    .global_settings
                    .as_option()
                    .and_then(|g| g.chat_lock_settings.as_option())
                    && let Some(verifier) = StoredSecretCode::from_wa_settings(cls)
                    && let Ok(serialized) = serde_json::to_string(&verifier)
                {
                    let _ = store_cloned.set_metadata(CHAT_LOCK_META_KEY, &serialized);
                }

                let lid_pairs: Vec<(String, String)> = hs
                    .phone_number_to_lid_mappings
                    .iter()
                    .filter_map(|m| match (m.lid_jid.as_deref(), m.pn_jid.as_deref()) {
                        (Some(lid), Some(pn)) => Some((lid.to_string(), pn.to_string())),
                        _ => None,
                    })
                    .collect();
                if !lid_pairs.is_empty() {
                    let _ = store_cloned.upsert_lid_mappings_batch(&lid_pairs);
                }

                for p in &hs.pushnames {
                    if let Some(id) = p.id.as_deref() {
                        let _ = store_cloned.upsert_contact(UpsertContact {
                            jid: id,
                            phone: &extract_phone(id),
                            push_name: p.pushname.as_deref(),
                            full_name: None,
                        });
                    }
                }
                for conv in &hs.conversations {
                    if let (Some(lid), Some(pn)) = (conv.lid_jid.as_deref(), conv.pn_jid.as_deref())
                    {
                        let _ = store_cloned.upsert_lid_mapping(lid, pn);
                    }
                    let chat_name = conv.name.as_deref().or(conv.display_name.as_deref());
                    let last_time = conv
                        .conversation_timestamp
                        .and_then(|s| ts_to_opt(s as i64));
                    let _ = store_cloned.upsert_chat(UpsertChat {
                        jid: &conv.id,
                        name: chat_name,
                        last_message_time: last_time,
                    });
                    let _ = store_cloned.upsert_chat_state(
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
                    );

                    let mut batch = Vec::with_capacity(conv.messages.len());
                    for hs_msg in &conv.messages {
                        let Some(web_msg) = hs_msg.message.as_option() else {
                            continue;
                        };
                        let Some(key) = web_msg.key.as_option() else {
                            continue;
                        };
                        let Some(id) = key.id.as_deref() else {
                            continue;
                        };
                        let Some(msg) = web_msg.message.as_option() else {
                            continue;
                        };
                        let chat_jid = key.remote_jid.as_deref().unwrap_or(&conv.id).to_string();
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

                        persist_interactive_metadata(
                            &store_cloned,
                            &chat_jid,
                            id,
                            &sender,
                            ts,
                            msg,
                        );
                        match extract_message_payload(msg) {
                            ExtractedEvent::Message(fields) => {
                                batch.push(upsert_from_fields(
                                    id,
                                    &chat_jid,
                                    chat_name.map(str::to_string),
                                    &sender,
                                    is_from_me,
                                    ts,
                                    fields,
                                ));
                            }
                            ExtractedEvent::Reaction {
                                target_id,
                                target_chat_jid,
                                emoji,
                            } => {
                                let target_chat =
                                    target_chat_jid.unwrap_or_else(|| chat_jid.clone());
                                let _ = store_cloned.upsert_reaction(
                                    &target_chat,
                                    &target_id,
                                    &sender,
                                    &emoji,
                                    ts,
                                );
                            }
                            ExtractedEvent::Edit {
                                target_id,
                                target_chat_jid,
                                new_content,
                            } => {
                                let target_chat =
                                    target_chat_jid.unwrap_or_else(|| chat_jid.clone());
                                let _ = store_cloned.apply_message_edit(
                                    &target_chat,
                                    &target_id,
                                    &new_content,
                                );
                            }
                            ExtractedEvent::Revoke {
                                target_id,
                                target_chat_jid,
                            } => {
                                let target_chat =
                                    target_chat_jid.unwrap_or_else(|| chat_jid.clone());
                                let _ = store_cloned.mark_message_deleted(&target_chat, &target_id);
                            }
                        }
                    }
                    if let Err(err) = store_cloned.upsert_messages_batch(&batch) {
                        error!("failed persisting history sync batch: {err}");
                    }
                }
                let _ = store_cloned.sync_lid_mappings_from_session_db(&session_db_cloned);
            });
        }
        Event::ContactUpdate(cu) => {
            health.record_event("contact_update");
            let jid_str = cu.jid.to_string();
            let _ = store.upsert_contact(UpsertContact {
                jid: &jid_str,
                phone: &extract_phone(&jid_str),
                push_name: None,
                full_name: cu.action.full_name.as_deref(),
            });
        }
        Event::GroupUpdate(gu) => {
            health.record_event("group_update");
            if let GroupNotificationAction::Subject { subject, .. } = &*gu.action {
                let group_jid = gu.group_jid.to_string();
                let _ = store.upsert_chat(UpsertChat {
                    jid: &group_jid,
                    name: Some(subject),
                    last_message_time: None,
                });
            }
        }
        Event::Receipt(receipt) => {
            health.record_event("receipt");
            let is_own_read =
                matches!(
                    receipt.r#type,
                    ReceiptType::ReadSelf | ReceiptType::PlayedSelf
                ) || (matches!(receipt.r#type, ReceiptType::Read | ReceiptType::Played)
                    && receipt.source.is_from_me);
            if is_own_read {
                let chat_jid = receipt.source.chat.to_string();
                let _ = store.clear_chat_unread(&chat_jid);
            }
        }
        Event::MarkChatAsReadUpdate(u) => {
            health.record_event("mark_chat_as_read");
            let jid = u.jid.to_string();
            if u.action.read.unwrap_or(true) {
                let _ = store.clear_chat_unread(&jid);
            } else {
                let _ = store.set_chat_marked_as_unread(&jid, true);
            }
        }
        Event::ArchiveUpdate(u) => {
            health.record_event("archive_update");
            let _ = store.set_chat_archived(&u.jid.to_string(), u.action.archived.unwrap_or(false));
        }
        Event::PinUpdate(u) => {
            health.record_event("pin_update");
            let _ = store.set_chat_pinned(&u.jid.to_string(), u.action.pinned.unwrap_or(false));
        }
        Event::MuteUpdate(u) => {
            health.record_event("mute_update");
            let jid = u.jid.to_string();
            let mute_until = if u.action.muted.unwrap_or(false) {
                Some(u.action.mute_end_timestamp.unwrap_or(i64::MAX))
            } else {
                None
            };
            let _ = store.set_chat_muted(&jid, mute_until);
        }
        Event::LockChatUpdate(u) => {
            health.record_event("lock_chat_update");
            let _ = store.set_chat_locked(&u.jid.to_string(), u.action.locked.unwrap_or(false));
        }
        Event::StarUpdate(u) => {
            health.record_event("star_update");
            let _ = store.set_message_starred(
                &u.chat_jid.to_string(),
                &u.message_id,
                u.action.starred.unwrap_or(false),
            );
        }
        Event::DeleteMessageForMeUpdate(u) => {
            health.record_event("delete_message_for_me");
            let _ = store.delete_message_local(&u.chat_jid.to_string(), &u.message_id);
        }
        Event::ClearChatUpdate(u) => {
            health.record_event("clear_chat_update");
            let _ = store.clear_chat_local(&u.jid.to_string(), u.delete_starred);
        }
        Event::DeleteChatUpdate(u) => {
            health.record_event("delete_chat_update");
            let _ = store.delete_chat_local(&u.jid.to_string());
        }
        Event::IncomingCall(call) => {
            health.record_event("incoming_call");
            let ts = call
                .timestamp
                .map(|t| ts_to_datetime(t.as_secs()))
                .unwrap_or_else(Utc::now);
            match &call.action {
                CallAction::Offer {
                    call_id,
                    call_creator,
                    is_video,
                    group_jid,
                    ..
                } => {
                    cache_active_call(
                        &ctx.active_calls,
                        call_id,
                        call.from.clone(),
                        call_creator.clone(),
                    );
                    let mut status = "incoming".to_string();
                    if ctx.auto_reject_calls {
                        match client.voip().reject(call).await {
                            Ok(()) => {
                                clear_active_call(&ctx.active_calls, call_id);
                                status = "auto_rejected".to_string();
                            }
                            Err(err) => warn!(%err, %call_id, "auto-reject incoming call failed"),
                        }
                    }
                    let _ = store.upsert_call(&CallRecord {
                        call_id: call_id.clone(),
                        caller_jid: call_creator.to_string(),
                        caller_name: call.notify.clone(),
                        group_jid: group_jid.as_ref().map(ToString::to_string),
                        is_video: *is_video,
                        is_group: group_jid.is_some(),
                        status: status.clone(),
                        timestamp: ts,
                    });
                    if let Some(ref wh) = ctx.webhooks {
                        wh.emit(
                            "call",
                            serde_json::json!({
                                "call_id": call_id,
                                "caller_jid": call_creator.to_string(),
                                "is_video": *is_video,
                                "is_group": group_jid.is_some(),
                                "status": status,
                            }),
                        );
                    }
                }
                CallAction::OfferNotice {
                    call_id,
                    call_creator,
                    is_video,
                    is_group,
                } => {
                    cache_active_call(
                        &ctx.active_calls,
                        call_id,
                        call.from.clone(),
                        call_creator.clone(),
                    );
                    let mut status = "incoming".to_string();
                    if ctx.auto_reject_calls {
                        match client.voip().reject(call).await {
                            Ok(()) => {
                                clear_active_call(&ctx.active_calls, call_id);
                                status = "auto_rejected".to_string();
                            }
                            Err(err) => warn!(%err, %call_id, "auto-reject call notice failed"),
                        }
                    }
                    let _ = store.upsert_call(&CallRecord {
                        call_id: call_id.clone(),
                        caller_jid: call_creator.to_string(),
                        caller_name: call.notify.clone(),
                        group_jid: None,
                        is_video: *is_video,
                        is_group: *is_group,
                        status: status.clone(),
                        timestamp: ts,
                    });
                    if let Some(ref wh) = ctx.webhooks {
                        wh.emit(
                            "call",
                            serde_json::json!({
                                "call_id": call_id,
                                "caller_jid": call_creator.to_string(),
                                "is_video": *is_video,
                                "is_group": *is_group,
                                "status": status,
                            }),
                        );
                    }
                }
                CallAction::Terminate {
                    call_id,
                    call_creator,
                    reason,
                    ..
                } => {
                    clear_active_call(&ctx.active_calls, call_id);
                    let status = match reason.as_deref() {
                        Some("accepted_elsewhere") => "accepted_elsewhere",
                        Some("rejected_elsewhere") => "rejected_elsewhere",
                        Some("timeout") | Some("group_call_ended") | None => "missed",
                        Some(_) => "ended",
                    };
                    let _ = store.upsert_call(&CallRecord {
                        call_id: call_id.clone(),
                        caller_jid: call_creator.to_string(),
                        caller_name: call.notify.clone(),
                        group_jid: None,
                        is_video: false,
                        is_group: false,
                        status: status.to_string(),
                        timestamp: ts,
                    });
                }
                _ => {}
            }
        }
        Event::MissedCall(missed) => {
            health.record_event("missed_call");
            clear_active_call(&ctx.active_calls, &missed.call_id);
            let _ = store.upsert_call(&CallRecord {
                call_id: missed.call_id.clone(),
                caller_jid: missed.from.to_string(),
                caller_name: None,
                group_jid: None,
                is_video: false,
                is_group: false,
                status: "missed".to_string(),
                timestamp: ts_to_datetime(missed.timestamp.as_secs()),
            });
        }
        Event::CallEndedElsewhere(ended) => {
            health.record_event("call_ended_elsewhere");
            clear_active_call(&ctx.active_calls, &ended.call_id);
            let _ = store.upsert_call(&CallRecord {
                call_id: ended.call_id.clone(),
                caller_jid: ended.from.to_string(),
                caller_name: None,
                group_jid: None,
                is_video: false,
                is_group: false,
                status: format!("{:?}", ended.outcome).to_ascii_lowercase(),
                timestamp: ts_to_datetime(ended.timestamp.as_secs()),
            });
        }
        Event::ContactUpdated(_) => {
            health.record_event("contact_updated");
        }
        _ => {}
    }
}

fn persist_interactive_metadata(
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
    {
        let question = poll.name.as_deref().unwrap_or("").to_string();
        let options: Vec<String> = poll
            .options
            .iter()
            .filter_map(|o| o.option_name.clone())
            .collect();
        let selectable = poll.selectable_options_count.unwrap_or(1);
        let _ = store.upsert_poll(&StoredPoll {
            message_id: message_id.to_string(),
            chat_jid: chat_jid.to_string(),
            creator_jid: sender_jid.to_string(),
            question,
            options,
            message_secret: sec.to_vec(),
            selectable_count: selectable,
            timestamp,
        });
    }

    if let Some(update) = msg.poll_update_message.as_option()
        && let Some(key) = update.poll_creation_message_key.as_option()
        && let Some(poll_id) = key.id.as_deref()
        && let Some(vote) = update.vote.as_option()
        && let (Some(payload), Some(iv)) = (vote.enc_payload.as_deref(), vote.enc_iv.as_deref())
    {
        let target_chat = key.remote_jid.as_deref().unwrap_or(chat_jid);
        let _ = store.upsert_poll_vote(&StoredPollVote {
            poll_message_id: poll_id.to_string(),
            chat_jid: target_chat.to_string(),
            voter_jid: sender_jid.to_string(),
            enc_payload: payload.to_vec(),
            enc_iv: iv.to_vec(),
            timestamp,
        });
    }

    if let (Some(ev), Some(sec)) = (msg.event_message.as_option(), secret)
        && sec.len() == 32
    {
        let _ = store.upsert_event(&StoredEvent {
            message_id: message_id.to_string(),
            chat_jid: chat_jid.to_string(),
            creator_jid: sender_jid.to_string(),
            name: ev.name.as_deref().unwrap_or("").to_string(),
            message_secret: sec.to_vec(),
            timestamp,
        });
    }
}

pub(super) fn collect_lid_pair(
    primary: &str,
    alt: Option<&Jid>,
    pairs: &mut Vec<(String, String)>,
) {
    let Some(alt_jid) = alt else {
        return;
    };
    let clean_primary = match primary.split_once('@') {
        Some((user, server)) => format!("{}@{server}", user.split(':').next().unwrap_or(user)),
        None => primary.to_string(),
    };
    let alt_str = alt_jid.to_non_ad().to_string();
    if clean_primary.ends_with("@lid") && alt_str.ends_with("@s.whatsapp.net") {
        pairs.push((clean_primary, alt_str));
    } else if alt_str.ends_with("@lid") && clean_primary.ends_with("@s.whatsapp.net") {
        pairs.push((alt_str, clean_primary));
    }
}

fn upsert_from_fields(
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

fn clear_qr_and_print_banner(jid: Option<&str>) {
    let banner = format_connected_banner(jid);
    if std::io::stderr().is_terminal() {
        eprint!("{CLEAR_TERMINAL_AND_SCROLLBACK}");
        eprintln!("{}", style_ok_banner_for_tty(&banner));
    } else {
        eprintln!("{banner}");
    }
}

fn ts_to_datetime(secs: i64) -> DateTime<Utc> {
    ts_to_opt(secs).unwrap_or_else(Utc::now)
}

pub(super) fn ts_to_opt(secs: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_opt(secs, 0).single()
}
