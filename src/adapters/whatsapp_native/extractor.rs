//! Pure extractor converting wrapped and base `wa::Message` protobufs into storage events.

use whatsapp_rust::prelude::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::domain::models::StickerAudioMeta;

/// Outcome of inspecting an inbound or history-synced `wa::Message` protobuf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractedEvent {
    Message(ExtractedMessageFields),
    Reaction {
        target_id: String,
        target_chat_jid: Option<String>,
        emoji: String,
    },
    Edit {
        target_id: String,
        target_chat_jid: Option<String>,
        new_content: String,
    },
    Revoke {
        target_id: String,
        target_chat_jid: Option<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedMessageFields {
    pub content: String,
    pub media_type: Option<String>,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub quoted_message_id: Option<String>,
    pub is_forwarded: bool,
    pub direct_path: Option<String>,
    pub media_url: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub file_length: Option<u64>,
    pub sticker_audio: Option<Box<StickerAudioMeta>>,
}

/// Pure extractor converting wrapped/base `wa::Message` payloads into storage actions.
pub fn extract_message_payload(raw_msg: &wa::Message) -> ExtractedEvent {
    let base = raw_msg.get_base_message();
    if let Some(action) = extract_protocol_action(base) {
        return action;
    }

    let mut out = ExtractedMessageFields {
        content: base.text_content().unwrap_or("").to_string(),
        ..Default::default()
    };

    if let Some(ext) = base.extended_text_message.as_option() {
        apply_context_info(ext.context_info.as_option(), &mut out);
    }

    if let Some(doc) = base.document_message.as_option() {
        extract_document_fields(doc, &mut out);
    } else if let Some(img) = base.image_message.as_option() {
        extract_image_fields(img, &mut out);
    } else if let Some(vid) = base.video_message.as_option() {
        extract_video_fields(vid, &mut out);
    } else if let Some(aud) = base.audio_message.as_option() {
        extract_audio_fields(aud, &mut out);
    } else if let Some(stk) = base.sticker_message.as_option() {
        extract_sticker_fields(raw_msg, stk, &mut out);
    } else {
        extract_rich_message_fields(base, &mut out);
    }

    ExtractedEvent::Message(out)
}

fn extract_protocol_action(base: &wa::Message) -> Option<ExtractedEvent> {
    use wa::message::protocol_message::Type as ProtocolType;

    if let Some(react) = base.reaction_message.as_option()
        && let Some(key) = react.key.as_option()
        && let Some(target_id) = key.id.clone()
    {
        return Some(ExtractedEvent::Reaction {
            target_id,
            target_chat_jid: key.remote_jid.clone(),
            emoji: react.text.clone().unwrap_or_default(),
        });
    }

    let pm = base.protocol_message.as_option()?;
    let key = pm.key.as_option()?;
    let target_id = key.id.clone()?;
    if pm.r#type == Some(ProtocolType::REVOKE) {
        return Some(ExtractedEvent::Revoke {
            target_id,
            target_chat_jid: key.remote_jid.clone(),
        });
    }
    if pm.r#type == Some(ProtocolType::MESSAGE_EDIT) || pm.edited_message.as_option().is_some() {
        let new_content = pm
            .edited_message
            .as_option()
            .and_then(|em| em.get_base_message().text_content())
            .unwrap_or("")
            .to_string();
        return Some(ExtractedEvent::Edit {
            target_id,
            target_chat_jid: key.remote_jid.clone(),
            new_content,
        });
    }
    None
}

fn extract_document_fields(doc: &wa::message::DocumentMessage, out: &mut ExtractedMessageFields) {
    out.media_type = Some("document".to_string());
    out.filename = doc.file_name.clone().or_else(|| doc.title.clone());
    out.mime_type = doc.mimetype.clone();
    out.direct_path = doc.direct_path.clone();
    out.media_url = doc.url.clone();
    out.media_key = doc.media_key.clone();
    out.file_sha256 = doc.file_sha256.clone();
    out.file_enc_sha256 = doc.file_enc_sha256.clone();
    out.file_length = doc.file_length;
    apply_context_info(doc.context_info.as_option(), out);
    if out.content.is_empty() {
        out.content = doc.caption.clone().unwrap_or_default();
    }
}

fn extract_image_fields(img: &wa::message::ImageMessage, out: &mut ExtractedMessageFields) {
    out.media_type = Some("image".to_string());
    out.mime_type = img.mimetype.clone();
    out.direct_path = img.direct_path.clone();
    out.media_url = img.url.clone();
    out.media_key = img.media_key.clone();
    out.file_sha256 = img.file_sha256.clone();
    out.file_enc_sha256 = img.file_enc_sha256.clone();
    out.file_length = img.file_length;
    apply_context_info(img.context_info.as_option(), out);
    if out.content.is_empty() {
        out.content = img.caption.clone().unwrap_or_default();
    }
}

fn extract_video_fields(vid: &wa::message::VideoMessage, out: &mut ExtractedMessageFields) {
    out.media_type = Some("video".to_string());
    out.mime_type = vid.mimetype.clone();
    out.direct_path = vid.direct_path.clone();
    out.media_url = vid.url.clone();
    out.media_key = vid.media_key.clone();
    out.file_sha256 = vid.file_sha256.clone();
    out.file_enc_sha256 = vid.file_enc_sha256.clone();
    out.file_length = vid.file_length;
    apply_context_info(vid.context_info.as_option(), out);
    if out.content.is_empty() {
        out.content = vid.caption.clone().unwrap_or_default();
    }
}

fn extract_audio_fields(aud: &wa::message::AudioMessage, out: &mut ExtractedMessageFields) {
    out.media_type = Some("audio".to_string());
    out.mime_type = aud.mimetype.clone();
    out.direct_path = aud.direct_path.clone();
    out.media_url = aud.url.clone();
    out.media_key = aud.media_key.clone();
    out.file_sha256 = aud.file_sha256.clone();
    out.file_enc_sha256 = aud.file_enc_sha256.clone();
    out.file_length = aud.file_length;
    apply_context_info(aud.context_info.as_option(), out);
}

fn extract_sticker_fields(
    raw_msg: &wa::Message,
    stk: &wa::message::StickerMessage,
    out: &mut ExtractedMessageFields,
) {
    out.media_type = Some("sticker".to_string());
    out.mime_type = stk.mimetype.clone();
    out.direct_path = stk.direct_path.clone();
    out.media_url = stk.url.clone();
    out.media_key = stk.media_key.clone();
    out.file_sha256 = stk.file_sha256.clone();
    out.file_enc_sha256 = stk.file_enc_sha256.clone();
    out.file_length = stk.file_length;
    out.sticker_audio = match stk.audio.as_ref() {
        Some(wa::message::sticker_message::Audio::AudioMessage(aud)) => {
            Some(Box::new(StickerAudioMeta {
                url: aud.url.clone(),
                direct_path: aud.direct_path.clone(),
                media_key: aud.media_key.clone(),
                file_sha256: aud.file_sha256.clone(),
                file_enc_sha256: aud.file_enc_sha256.clone(),
                file_length: aud.file_length,
                mime_type: aud.mimetype.clone(),
                media_key_timestamp: aud.media_key_timestamp,
                seconds: aud.seconds,
            }))
        }
        _ => None,
    };
    if out.content.is_empty()
        && (out.sticker_audio.is_some() || has_audio_sticker_envelope(raw_msg))
    {
        let label = stk
            .accessibility_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        out.content = match label {
            Some(l) => format!("[Audio Sticker] {l}"),
            None => "[Audio Sticker]".to_string(),
        };
    }
    apply_context_info(stk.context_info.as_option(), out);
}

fn extract_rich_message_fields(base: &wa::Message, out: &mut ExtractedMessageFields) {
    if let Some(poll) = base
        .poll_creation_message
        .as_option()
        .or_else(|| base.poll_creation_message_v2.as_option())
        .or_else(|| base.poll_creation_message_v3.as_option())
    {
        out.media_type = Some("poll".to_string());
        out.content = format_poll(poll);
        apply_context_info(poll.context_info.as_option(), out);
    } else if let Some(contact) = base.contact_message.as_option() {
        out.media_type = Some("contact".to_string());
        out.content = format_contact_card(contact);
        apply_context_info(contact.context_info.as_option(), out);
    } else if let Some(arr) = base.contacts_array_message.as_option() {
        extract_contacts_array_fields(arr, out);
    } else if let Some(loc) = base.location_message.as_option() {
        out.media_type = Some("location".to_string());
        out.content = format_location(loc);
        apply_context_info(loc.context_info.as_option(), out);
    } else if let Some(live) = base.live_location_message.as_option() {
        extract_live_location_fields(live, out);
    } else if let Some(ev) = base.event_message.as_option() {
        extract_event_fields(ev, out);
    }
}

fn extract_contacts_array_fields(
    arr: &wa::message::ContactsArrayMessage,
    out: &mut ExtractedMessageFields,
) {
    out.media_type = Some("contact".to_string());
    let names: Vec<String> = arr
        .contacts
        .iter()
        .filter_map(|c| c.display_name.as_deref().map(str::trim))
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .collect();
    let label = if !names.is_empty() {
        names.join(", ")
    } else {
        arr.display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Contactos")
            .to_string()
    };
    out.content = format!("[Contactos] {label}");
    apply_context_info(arr.context_info.as_option(), out);
}

fn extract_live_location_fields(
    live: &wa::message::LiveLocationMessage,
    out: &mut ExtractedMessageFields,
) {
    out.media_type = Some("location".to_string());
    let lat = live.degrees_latitude.unwrap_or(0.0);
    let lon = live.degrees_longitude.unwrap_or(0.0);
    let caption = live
        .caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    out.content = match caption {
        Some(c) => format!("[Ubicación en vivo] {c} ({lat:.6}, {lon:.6})"),
        None => format!("[Ubicación en vivo] ({lat:.6}, {lon:.6})"),
    };
    apply_context_info(live.context_info.as_option(), out);
}

fn extract_event_fields(ev: &wa::message::EventMessage, out: &mut ExtractedMessageFields) {
    out.media_type = Some("event".to_string());
    let name = ev
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Evento");
    let desc = ev
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    out.content = match desc {
        Some(d) => format!("[Evento] {name}: {d}"),
        None => format!("[Evento] {name}"),
    };
    apply_context_info(ev.context_info.as_option(), out);
}

fn has_audio_sticker_envelope(mut current: &wa::Message) -> bool {
    for _ in 0..16 {
        if current.audio_sticker_message.is_set() {
            return true;
        }
        let next = current
            .device_sent_message
            .as_option()
            .and_then(|w| w.message.as_option())
            .or_else(|| {
                current
                    .ephemeral_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .bot_forwarded_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            })
            .or_else(|| {
                current
                    .group_mentioned_message
                    .as_option()
                    .and_then(|w| w.message.as_option())
            });
        match next {
            Some(inner) => current = inner,
            None => break,
        }
    }
    false
}

pub(super) fn apply_context_info(ctx: Option<&wa::ContextInfo>, out: &mut ExtractedMessageFields) {
    if let Some(c) = ctx {
        if let Some(ref sid) = c.stanza_id
            && !sid.is_empty()
        {
            out.quoted_message_id = Some(sid.clone());
        }
        if c.is_forwarded.unwrap_or(false) || c.forwarding_score.unwrap_or(0) > 0 {
            out.is_forwarded = true;
        }
    }
}

pub(super) fn format_poll(poll: &wa::message::PollCreationMessage) -> String {
    let name = poll.name.as_deref().unwrap_or("Encuesta");
    let opts: Vec<&str> = poll
        .options
        .iter()
        .filter_map(|o| o.option_name.as_deref())
        .collect();
    if opts.is_empty() {
        format!("[Poll] {name}")
    } else {
        format!("[Poll] {name}: {}", opts.join(", "))
    }
}

pub(super) fn escape_vcard_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | ';' | ',' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

pub(super) fn extract_vcard_phone(vcard: &str) -> Option<String> {
    for line in vcard.lines() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("TEL")
            && let Some((_, val)) = trimmed.split_once(':')
        {
            let phone = val.trim();
            if !phone.is_empty() {
                return Some(phone.to_string());
            }
        }
    }
    None
}

pub(super) fn format_contact_card(contact: &wa::message::ContactMessage) -> String {
    let name = contact
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Contacto");
    let phone = contact.vcard.as_deref().and_then(extract_vcard_phone);
    match phone {
        Some(p) => format!("[Contacto] {name} ({p})"),
        None => format!("[Contacto] {name}"),
    }
}

pub(super) fn format_location(loc: &wa::message::LocationMessage) -> String {
    let lat = loc.degrees_latitude.unwrap_or(0.0);
    let lon = loc.degrees_longitude.unwrap_or(0.0);
    let mut parts = Vec::new();
    if let Some(name) = loc.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(name);
    }
    if let Some(addr) = loc
        .address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        parts.push(addr);
    }
    if parts.is_empty() {
        format!("[Ubicación] ({lat:.6}, {lon:.6})")
    } else {
        format!("[Ubicación] {} ({lat:.6}, {lon:.6})", parts.join(", "))
    }
}
