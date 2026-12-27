use whatsapp_rust::prelude::{Jid, MessageBuilderExt};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use super::extractor::{
    ExtractedEvent, escape_vcard_value, extract_message_payload, extract_vcard_phone,
};

#[test]
fn extracts_quoted_forwarded_poll_reaction_edit_revoke_and_wrapped() {
    // Quoted + forwarded extended text wrapped inside ephemeral container
    let mut ctx = wa::ContextInfo::default();
    ctx.stanza_id = Some("orig-42".to_string());
    ctx.is_forwarded = Some(true);
    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some("Respuesta citada".to_string());
    ext.context_info = MessageField::some(ctx);
    let mut inner = wa::Message::default();
    inner.extended_text_message = MessageField::some(ext);
    let mut future = wa::message::FutureProofMessage::default();
    future.message = MessageField::some(inner);
    let mut wrapped = wa::Message::default();
    wrapped.ephemeral_message = MessageField::some(future);

    match extract_message_payload(&wrapped) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.content, "Respuesta citada");
            assert_eq!(f.quoted_message_id.as_deref(), Some("orig-42"));
            assert!(f.is_forwarded);
        }
        other => panic!("expected message, got {other:?}"),
    }

    // Poll creation
    let mut poll = wa::message::PollCreationMessage::default();
    poll.name = Some("Horario".to_string());
    let mut o1 = wa::message::poll_creation_message::Option::default();
    o1.option_name = Some("Lunes".to_string());
    let mut o2 = wa::message::poll_creation_message::Option::default();
    o2.option_name = Some("Martes".to_string());
    poll.options = vec![o1, o2];
    let mut poll_msg = wa::Message::default();
    poll_msg.poll_creation_message = MessageField::some(poll);
    match extract_message_payload(&poll_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("poll"));
            assert_eq!(f.content, "[Poll] Horario: Lunes, Martes");
        }
        other => panic!("expected poll message, got {other:?}"),
    }

    // Reaction
    let mut key = wa::MessageKey::default();
    key.id = Some("m-target".to_string());
    key.remote_jid = Some("15550002222@s.whatsapp.net".to_string());
    let mut react = wa::message::ReactionMessage::default();
    react.key = MessageField::some(key.clone());
    react.text = Some("🙏".to_string());
    let mut react_msg = wa::Message::default();
    react_msg.reaction_message = MessageField::some(react);
    assert_eq!(
        extract_message_payload(&react_msg),
        ExtractedEvent::Reaction {
            target_id: "m-target".to_string(),
            target_chat_jid: Some("15550002222@s.whatsapp.net".to_string()),
            emoji: "🙏".to_string(),
        }
    );

    // Edit protocol message
    let mut edit_pm = wa::message::ProtocolMessage::default();
    edit_pm.key = MessageField::some(key.clone());
    edit_pm.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
    edit_pm.edited_message = MessageField::some(wa::Message::text("Texto corregido"));
    let mut edit_msg = wa::Message::default();
    edit_msg.protocol_message = MessageField::some(edit_pm);
    assert_eq!(
        extract_message_payload(&edit_msg),
        ExtractedEvent::Edit {
            target_id: "m-target".to_string(),
            target_chat_jid: Some("15550002222@s.whatsapp.net".to_string()),
            new_content: "Texto corregido".to_string(),
        }
    );

    // Revoke protocol message
    let mut rev_pm = wa::message::ProtocolMessage::default();
    rev_pm.key = MessageField::some(key);
    rev_pm.r#type = Some(wa::message::protocol_message::Type::REVOKE);
    let mut rev_msg = wa::Message::default();
    rev_msg.protocol_message = MessageField::some(rev_pm);
    assert_eq!(
        extract_message_payload(&rev_msg),
        ExtractedEvent::Revoke {
            target_id: "m-target".to_string(),
            target_chat_jid: Some("15550002222@s.whatsapp.net".to_string()),
        }
    );

    // Contact card extraction (vCard phone parsed)
    let mut contact = wa::message::ContactMessage::default();
    contact.display_name = Some("Jane Doe".to_string());
    contact.vcard = Some(
        "BEGIN:VCARD\nVERSION:3.0\nFN:Jane Doe\nTEL;type=CELL:+15550001234\nEND:VCARD".to_string(),
    );
    let mut contact_msg = wa::Message::default();
    contact_msg.contact_message = MessageField::some(contact);
    match extract_message_payload(&contact_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("contact"));
            assert_eq!(f.content, "[Contacto] Jane Doe (+15550001234)");
        }
        other => panic!("expected contact message, got {other:?}"),
    }

    // Location extraction
    let mut loc = wa::message::LocationMessage::default();
    loc.degrees_latitude = Some(37.7749);
    loc.degrees_longitude = Some(-122.4194);
    loc.name = Some("Central Station".to_string());
    loc.address = Some("123 Main St, Metropolis".to_string());
    let mut loc_msg = wa::Message::default();
    loc_msg.location_message = MessageField::some(loc);
    match extract_message_payload(&loc_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("location"));
            assert!(f.content.contains("Central Station"));
            assert!(f.content.contains("37.774900"));
        }
        other => panic!("expected location message, got {other:?}"),
    }

    // Event extraction
    let mut ev = wa::message::EventMessage::default();
    ev.name = Some("Reunión semanal".to_string());
    ev.description = Some("Revisar release v0.4.0".to_string());
    let mut ev_msg = wa::Message::default();
    ev_msg.event_message = MessageField::some(ev);
    match extract_message_payload(&ev_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("event"));
            assert_eq!(
                f.content,
                "[Evento] Reunión semanal: Revisar release v0.4.0"
            );
        }
        other => panic!("expected event message, got {other:?}"),
    }
}

#[test]
fn extracts_location_contact_vcard_event_and_media_fields() {
    // Location message
    let mut loc_msg = wa::Message::default();
    let mut loc = wa::message::LocationMessage::default();
    loc.degrees_latitude = Some(-33.4489);
    loc.degrees_longitude = Some(-70.6693);
    loc.name = Some("Santiago".to_string());
    loc.address = Some("Plaza de Armas".to_string());
    loc_msg.location_message = MessageField::some(loc);
    match extract_message_payload(&loc_msg) {
        ExtractedEvent::Message(fields) => {
            assert_eq!(fields.media_type.as_deref(), Some("location"));
            assert!(fields.content.contains("Santiago"));
            assert!(fields.content.contains("-33.4489"));
        }
        other => panic!("expected location message, got {other:?}"),
    }

    // Contact vCard message
    let mut vcard_msg = wa::Message::default();
    let mut cm = wa::message::ContactMessage::default();
    cm.display_name = Some("Ana Perez".to_string());
    cm.vcard = Some(
        "BEGIN:VCARD\nVERSION:3.0\nFN:Ana Perez\nTEL;TYPE=CELL:+56912345678\nEND:VCARD".to_string(),
    );
    vcard_msg.contact_message = MessageField::some(cm);
    match extract_message_payload(&vcard_msg) {
        ExtractedEvent::Message(fields) => {
            assert_eq!(fields.media_type.as_deref(), Some("contact"));
            assert!(fields.content.contains("Ana Perez"));
            assert!(fields.content.contains("+56912345678"));
        }
        other => panic!("expected contact message, got {other:?}"),
    }

    // Event message
    let mut ev_msg = wa::Message::default();
    let mut ev = wa::message::EventMessage::default();
    ev.name = Some("Daily Sync".to_string());
    ev.description = Some("Sprint planning".to_string());
    ev_msg.event_message = MessageField::some(ev);
    match extract_message_payload(&ev_msg) {
        ExtractedEvent::Message(fields) => {
            assert!(fields.content.contains("Daily Sync"));
        }
        other => panic!("expected event message, got {other:?}"),
    }
}

#[test]
fn vcard_escape_and_phone_extraction_handle_special_chars() {
    assert_eq!(escape_vcard_value("A;B,C\\D\nE"), "A\\;B\\,C\\\\D\\nE");
    let card = "BEGIN:VCARD\nVERSION:3.0\nTEL;waid=56988887777:+56 9 8888 7777\nEND:VCARD";
    assert_eq!(
        extract_vcard_phone(card).as_deref(),
        Some("+56 9 8888 7777")
    );
    assert_eq!(
        extract_vcard_phone("BEGIN:VCARD\nFN:NoPhone\nEND:VCARD"),
        None
    );
}

#[test]
fn build_forward_protobuf_handles_text_image_audio_video_document_and_errors() {
    let base = crate::domain::models::MessageRecord {
        id: "M1".to_string(),
        chat_jid: "56911112222@s.whatsapp.net".to_string(),
        sender: "me".to_string(),
        sender_name: None,
        chat_name: None,
        content: "hola mundo".to_string(),
        timestamp: chrono::Utc::now(),
        is_from_me: true,
        media_type: None,
        filename: None,
        mime_type: None,
        quoted_message_id: None,
        is_edited: false,
        is_deleted: false,
        is_forwarded: false,
        is_starred: false,
        has_sticker_audio: false,
        reactions: Vec::new(),
        direct_path: None,
        media_url: None,
        media_key: None,
        file_sha256: None,
        file_enc_sha256: None,
        file_length: None,
        sticker_audio: None,
    };

    let text_fwd = super::media_ops::build_forward_protobuf(&base).unwrap();
    assert_eq!(
        text_fwd
            .extended_text_message
            .as_option()
            .and_then(|e| e.text.as_deref()),
        Some("hola mundo")
    );
    assert_eq!(
        text_fwd
            .extended_text_message
            .as_option()
            .and_then(|e| e.context_info.as_option())
            .and_then(|c| c.is_forwarded),
        Some(true)
    );

    // Deleted message cannot be forwarded
    let mut deleted = base.clone();
    deleted.is_deleted = true;
    assert!(super::media_ops::build_forward_protobuf(&deleted).is_err());

    // Image with media metadata builds forwarded ImageMessage
    let mut img = base.clone();
    img.media_type = Some("image".to_string());
    img.mime_type = Some("image/jpeg".to_string());
    img.media_url = Some("https://mmg.whatsapp.net/img".to_string());
    img.direct_path = Some("/v/img".to_string());
    img.media_key = Some(vec![1u8; 32]);
    img.file_sha256 = Some(vec![2u8; 32]);
    img.file_enc_sha256 = Some(vec![3u8; 32]);
    img.file_length = Some(1234);
    let img_fwd = super::media_ops::build_forward_protobuf(&img).unwrap();
    assert!(img_fwd.image_message.is_set());

    // Document builds forwarded DocumentMessage
    let mut doc = img.clone();
    doc.media_type = Some("document".to_string());
    doc.filename = Some("invoice.pdf".to_string());
    doc.mime_type = Some("application/pdf".to_string());
    let doc_fwd = super::media_ops::build_forward_protobuf(&doc).unwrap();
    assert!(doc_fwd.document_message.is_set());
}

#[test]
fn collect_lid_pair_handles_both_directions_and_ignores_groups() {
    let mut pairs = Vec::new();
    let lid: Jid = "132199647035457:2@lid".parse().unwrap();
    let pn: Jid = "56944423580:0@s.whatsapp.net".parse().unwrap();
    let grp: Jid = "120363012345678901@g.us".parse().unwrap();

    super::events::collect_lid_pair("56944423580@s.whatsapp.net", Some(&lid), &mut pairs);
    super::events::collect_lid_pair("132199647035457@lid", Some(&pn), &mut pairs);
    super::events::collect_lid_pair("120363012345678901@g.us", Some(&grp), &mut pairs);

    assert_eq!(pairs.len(), 2);
    assert_eq!(
        pairs[0],
        (
            "132199647035457@lid".to_string(),
            "56944423580@s.whatsapp.net".to_string()
        )
    );
    assert_eq!(
        pairs[1],
        (
            "132199647035457@lid".to_string(),
            "56944423580@s.whatsapp.net".to_string()
        )
    );
}

#[test]
fn remove_session_db_files_deletes_wal_and_shm_but_preserves_messages_db() {
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("session.db");
    let session_wal = dir.path().join("session.db-wal");
    let session_shm = dir.path().join("session.db-shm");
    let messages = dir.path().join("messages.db");

    for p in [&session, &session_wal, &session_shm, &messages] {
        std::fs::write(p, b"data").unwrap();
    }

    super::supervisor::remove_session_db_files(&session);
    assert!(!session.exists());
    assert!(!session_wal.exists());
    assert!(!session_shm.exists());
    assert!(
        messages.exists(),
        "messages.db must NEVER be removed during relink"
    );
}

#[test]
fn parse_send_jid_routes_to_canonical_lid_when_mapped() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        crate::storage::sqlite::SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    store
        .upsert_lid_mapping("132199647035457@lid", "56944423580@s.whatsapp.net")
        .unwrap();
    store
        .upsert_chat(crate::storage::sqlite::UpsertChat {
            jid: "132199647035457@lid",
            name: Some("Self"),
            last_message_time: Some(chrono::Utc::now()),
        })
        .unwrap();

    let cfg = crate::config::AppConfig {
        store_dir: dir.path().to_path_buf(),
        ..Default::default()
    };
    let adapter = super::NativeWhatsAppAdapter::new(
        cfg,
        store,
        std::sync::Arc::new(crate::domain::pairing::PairingHub::new()),
    )
    .unwrap();
    let (canonical, jid) = adapter.parse_send_jid("+56944423580").unwrap();
    assert_eq!(canonical, "132199647035457@lid");
    assert_eq!(jid.to_string(), "132199647035457@lid");
}

#[test]
fn extracts_plain_conversation_image_video_audio_ptt_document_and_sticker() {
    // Plain conversation
    let plain = wa::Message::text("Hola directo");
    match extract_message_payload(&plain) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.content, "Hola directo");
            assert!(f.media_type.is_none());
            assert!(!f.is_forwarded);
        }
        other => panic!("expected plain message, got {other:?}"),
    }

    // Image with caption and download metadata
    let mut img = wa::message::ImageMessage::default();
    img.caption = Some("Comprobante pago".to_string());
    img.mimetype = Some("image/jpeg".to_string());
    img.url = Some("https://mmg.whatsapp.net/o1/img".to_string());
    img.direct_path = Some("/o1/img".to_string());
    img.media_key = Some(vec![7u8; 32]);
    img.file_length = Some(4096);
    let mut img_msg = wa::Message::default();
    img_msg.image_message = MessageField::some(img);
    match extract_message_payload(&img_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("image"));
            assert_eq!(f.content, "Comprobante pago");
            assert_eq!(f.mime_type.as_deref(), Some("image/jpeg"));
            assert_eq!(f.file_length, Some(4096));
        }
        other => panic!("expected image message, got {other:?}"),
    }

    // Video message
    let mut vid = wa::message::VideoMessage::default();
    vid.caption = Some("Demo".to_string());
    vid.mimetype = Some("video/mp4".to_string());
    let mut vid_msg = wa::Message::default();
    vid_msg.video_message = MessageField::some(vid);
    match extract_message_payload(&vid_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("video"));
            assert_eq!(f.content, "Demo");
        }
        other => panic!("expected video message, got {other:?}"),
    }

    // Audio PTT voice note
    let mut aud = wa::message::AudioMessage::default();
    aud.ptt = Some(true);
    aud.mimetype = Some("audio/ogg; codecs=opus".to_string());
    let mut aud_msg = wa::Message::default();
    aud_msg.audio_message = MessageField::some(aud);
    match extract_message_payload(&aud_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("audio"));
            assert_eq!(f.mime_type.as_deref(), Some("audio/ogg; codecs=opus"));
        }
        other => panic!("expected audio message, got {other:?}"),
    }

    // Document with filename and caption
    let mut doc = wa::message::DocumentMessage::default();
    doc.file_name = Some("contrato.pdf".to_string());
    doc.caption = Some("Adjunto firmado".to_string());
    doc.mimetype = Some("application/pdf".to_string());
    let mut doc_msg = wa::Message::default();
    doc_msg.document_message = MessageField::some(doc);
    match extract_message_payload(&doc_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("document"));
            assert_eq!(f.filename.as_deref(), Some("contrato.pdf"));
            assert_eq!(f.content, "Adjunto firmado");
        }
        other => panic!("expected document message, got {other:?}"),
    }

    // Sticker
    let mut stk = wa::message::StickerMessage::default();
    stk.mimetype = Some("image/webp".to_string());
    let mut stk_msg = wa::Message::default();
    stk_msg.sticker_message = MessageField::some(stk);
    match extract_message_payload(&stk_msg) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("sticker"));
        }
        other => panic!("expected sticker message, got {other:?}"),
    }
}

#[test]
fn unwraps_device_sent_and_view_once_and_ignores_empty_proto() {
    // DeviceSentMessage wrapping a conversation
    let mut dsm = wa::message::DeviceSentMessage::default();
    dsm.destination_jid = Some("56912345678@s.whatsapp.net".to_string());
    dsm.message = MessageField::some(wa::Message::text("Enviado desde iPhone"));
    let mut outer = wa::Message::default();
    outer.device_sent_message = MessageField::some(dsm);
    match extract_message_payload(&outer) {
        ExtractedEvent::Message(f) => assert_eq!(f.content, "Enviado desde iPhone"),
        other => panic!("expected unwrapped DeviceSentMessage, got {other:?}"),
    }

    // View-once v2 wrapper
    let mut inner = wa::Message::default();
    let mut img = wa::message::ImageMessage::default();
    img.caption = Some("Solo una vez".to_string());
    inner.image_message = MessageField::some(img);
    let mut fp = wa::message::FutureProofMessage::default();
    fp.message = MessageField::some(inner);
    let mut vo = wa::Message::default();
    vo.view_once_message_v2 = MessageField::some(fp);
    match extract_message_payload(&vo) {
        ExtractedEvent::Message(f) => {
            assert_eq!(f.media_type.as_deref(), Some("image"));
            assert_eq!(f.content, "Solo una vez");
        }
        other => panic!("expected view-once image, got {other:?}"),
    }

    // Empty protobuf emits empty content without panicking
    let empty = wa::Message::default();
    match extract_message_payload(&empty) {
        ExtractedEvent::Message(f) => assert!(f.content.is_empty()),
        other => panic!("unexpected event for empty proto: {other:?}"),
    }
}

#[test]
fn build_forward_protobuf_covers_video_audio_sticker_and_missing_keys() {
    let base = crate::domain::models::MessageRecord {
        id: "M-media".to_string(),
        chat_jid: "56911112222@s.whatsapp.net".to_string(),
        sender: "me".to_string(),
        sender_name: None,
        chat_name: None,
        content: "caption".to_string(),
        timestamp: chrono::Utc::now(),
        is_from_me: true,
        media_type: Some("video".to_string()),
        filename: None,
        mime_type: Some("video/mp4".to_string()),
        quoted_message_id: None,
        is_edited: false,
        is_deleted: false,
        is_forwarded: false,
        is_starred: false,
        has_sticker_audio: false,
        reactions: Vec::new(),
        direct_path: Some("/v/vid".to_string()),
        media_url: Some("https://mmg.whatsapp.net/vid".to_string()),
        media_key: Some(vec![9u8; 32]),
        file_sha256: Some(vec![8u8; 32]),
        file_enc_sha256: Some(vec![7u8; 32]),
        file_length: Some(9999),
        sticker_audio: None,
    };

    let vid_fwd = super::media_ops::build_forward_protobuf(&base).unwrap();
    assert!(vid_fwd.video_message.is_set());

    let mut aud = base.clone();
    aud.media_type = Some("audio".to_string());
    aud.mime_type = Some("audio/ogg".to_string());
    let aud_fwd = super::media_ops::build_forward_protobuf(&aud).unwrap();
    assert!(aud_fwd.audio_message.is_set());

    let mut stk = base.clone();
    stk.media_type = Some("sticker".to_string());
    stk.mime_type = Some("image/webp".to_string());
    let stk_fwd = super::media_ops::build_forward_protobuf(&stk).unwrap();
    assert!(stk_fwd.sticker_message.is_set());

    // Missing media_key for media falls back cleanly or errors without panicking
    let mut broken = base.clone();
    broken.media_key = None;
    broken.content.clear();
    assert!(super::media_ops::build_forward_protobuf(&broken).is_err());
}

#[test]
fn inbound_live_message_auto_unarchives_archived_chat() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        crate::storage::sqlite::SqliteMessageStore::open(&dir.path().join("unarchive.db")).unwrap();
    let chat = "56933334444@s.whatsapp.net";
    store
        .upsert_chat(crate::storage::sqlite::UpsertChat {
            jid: chat,
            name: Some("Archived Friend"),
            last_message_time: Some(chrono::Utc::now()),
        })
        .unwrap();
    store.set_chat_archived(chat, true).unwrap();
    assert!(store.get_chat(chat, false).unwrap().unwrap().is_archived);

    store
        .upsert_messages_batch_with_unread(
            &[crate::storage::sqlite::UpsertMessage {
                id: "m-new-1".to_string(),
                chat_jid: chat.to_string(),
                chat_name: Some("Archived Friend".to_string()),
                sender: chat.to_string(),
                content: "Volvi!".to_string(),
                timestamp: chrono::Utc::now(),
                is_from_me: false,
                media_type: None,
                filename: None,
                mime_type: None,
                quoted_message_id: None,
                is_edited: false,
                is_deleted: false,
                is_forwarded: false,
                direct_path: None,
                media_url: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
                sticker_audio: None,
            }],
            true,
        )
        .unwrap();

    let updated = store.get_chat(chat, true).unwrap().unwrap();
    assert!(
        !updated.is_archived,
        "live inbound message must auto-unarchive an archived chat"
    );
    assert_eq!(updated.unread_count, 1);
}

#[test]
fn extracts_and_forwards_audio_sticker_preserving_companion_audio() {
    let mut aud = wa::message::AudioMessage::default();
    aud.url = Some("https://mmg.whatsapp.net/aud".to_string());
    aud.direct_path = Some("/v/t62.7114-24/aud".to_string());
    aud.media_key = Some(vec![11u8; 32]);
    aud.file_sha256 = Some(vec![22u8; 32]);
    aud.file_enc_sha256 = Some(vec![33u8; 32]);
    aud.file_length = Some(8192);
    aud.mimetype = Some("audio/ogg; codecs=opus".to_string());
    aud.seconds = Some(3);

    let mut stk = wa::message::StickerMessage::default();
    stk.url = Some("https://mmg.whatsapp.net/stk".to_string());
    stk.direct_path = Some("/v/t62.15575-24/stk".to_string());
    stk.media_key = Some(vec![1u8; 32]);
    stk.file_sha256 = Some(vec![2u8; 32]);
    stk.file_enc_sha256 = Some(vec![3u8; 32]);
    stk.file_length = Some(4096);
    stk.mimetype = Some("image/webp".to_string());
    stk.accessibility_label = Some("risa".to_string());
    stk.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
        aud,
    )));

    let mut inner = wa::Message::default();
    inner.sticker_message = MessageField::some(stk);
    let mut fp = wa::message::FutureProofMessage::default();
    fp.message = MessageField::some(inner);
    let mut wrapped = wa::Message::default();
    wrapped.audio_sticker_message = MessageField::some(fp);

    let extracted = match extract_message_payload(&wrapped) {
        ExtractedEvent::Message(f) => f,
        other => panic!("expected audio sticker message, got {other:?}"),
    };
    assert_eq!(extracted.media_type.as_deref(), Some("sticker"));
    assert_eq!(extracted.content, "[Audio Sticker] risa");
    let sa = extracted
        .sticker_audio
        .clone()
        .expect("companion sticker audio metadata");
    assert_eq!(sa.direct_path.as_deref(), Some("/v/t62.7114-24/aud"));
    assert_eq!(sa.file_length, Some(8192));
    assert_eq!(sa.seconds, Some(3));

    let record = crate::domain::models::MessageRecord {
        id: "M-aud-stk".to_string(),
        chat_jid: "56911112222@s.whatsapp.net".to_string(),
        sender: "56911112222@s.whatsapp.net".to_string(),
        sender_name: None,
        chat_name: None,
        content: extracted.content,
        timestamp: chrono::Utc::now(),
        is_from_me: false,
        media_type: extracted.media_type,
        filename: None,
        mime_type: extracted.mime_type,
        quoted_message_id: None,
        is_edited: false,
        is_deleted: false,
        is_forwarded: false,
        is_starred: false,
        has_sticker_audio: true,
        reactions: Vec::new(),
        direct_path: extracted.direct_path,
        media_url: extracted.media_url,
        media_key: extracted.media_key,
        file_sha256: extracted.file_sha256,
        file_enc_sha256: extracted.file_enc_sha256,
        file_length: extracted.file_length,
        sticker_audio: Some(sa),
    };

    let fwd = super::media_ops::build_forward_protobuf(&record).unwrap();
    let fwd_stk = fwd
        .audio_sticker_message
        .as_option()
        .and_then(|w| w.message.as_option())
        .and_then(|m| m.sticker_message.as_option())
        .expect("forwarded audio_sticker_message");
    assert_eq!(fwd_stk.direct_path.as_deref(), Some("/v/t62.15575-24/stk"));
    match fwd_stk.audio.as_ref() {
        Some(wa::message::sticker_message::Audio::AudioMessage(fwd_aud)) => {
            assert_eq!(fwd_aud.direct_path.as_deref(), Some("/v/t62.7114-24/aud"));
            assert_eq!(fwd_aud.seconds, Some(3));
        }
        other => panic!("expected forwarded AudioMessage, got {other:?}"),
    }
}

#[test]
fn vcard_escape_strips_carriage_returns_and_escapes_newlines() {
    assert_eq!(
        escape_vcard_value("Line1\r\nTEL:+1999\nEND:VCARD"),
        "Line1\\nTEL:+1999\\nEND:VCARD"
    );
}

#[test]
fn active_client_returns_gateway_error_when_disconnected_without_panicking() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        crate::storage::sqlite::SqliteMessageStore::open(&dir.path().join("disc.db")).unwrap();
    let cfg = crate::config::AppConfig {
        store_dir: dir.path().to_path_buf(),
        ..Default::default()
    };
    let adapter = super::NativeWhatsAppAdapter::new(
        cfg,
        store,
        std::sync::Arc::new(crate::domain::pairing::PairingHub::new()),
    )
    .unwrap();
    assert!(adapter.active_client().is_err());
    assert!(adapter.take_client().is_none());
}

#[test]
fn active_call_registry_evicts_oldest_fifo_and_refreshes_duplicates() {
    let mut reg = super::ActiveCallRegistry::with_capacity(2);
    let p1: Jid = "56911111111@s.whatsapp.net".parse().unwrap();
    let p2: Jid = "56922222222@s.whatsapp.net".parse().unwrap();
    let p3: Jid = "56933333333@s.whatsapp.net".parse().unwrap();

    reg.insert("call-1", p1.clone(), p1.clone());
    reg.insert("call-2", p2.clone(), p2.clone());
    assert_eq!(reg.len(), 2);

    reg.insert("call-1", p1.clone(), p1.clone());
    reg.insert("call-3", p3.clone(), p3.clone());
    assert_eq!(reg.len(), 2);
    assert!(reg.get("call-2").is_none());
    assert!(reg.get("call-1").is_some());
    assert!(reg.get("call-3").is_some());

    reg.clear();
    assert_eq!(reg.len(), 0);
    assert!(reg.get("call-1").is_none());
}

#[test]
fn caller_matches_call_verifies_pn_lid_equivalents_and_rejects_spoofed_caller() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        crate::storage::sqlite::SqliteMessageStore::open(&dir.path().join("calls.db")).unwrap();
    store
        .upsert_lid_mapping("132199647035457@lid", "56944423580@s.whatsapp.net")
        .unwrap();

    let peer: Jid = "132199647035457:2@lid".parse().unwrap();
    let creator: Jid = "132199647035457@lid".parse().unwrap();

    assert!(super::ops_v5::caller_matches_call(
        &store,
        "56944423580@s.whatsapp.net",
        &peer,
        &creator
    ));
    assert!(super::ops_v5::caller_matches_call(
        &store,
        "132199647035457@lid",
        &peer,
        &creator
    ));
    assert!(!super::ops_v5::caller_matches_call(
        &store,
        "56999990000@s.whatsapp.net",
        &peer,
        &creator
    ));
}

#[test]
fn is_webhook_allowed_blocks_locked_chats_and_out_of_scope_recipients() {
    let dir = tempfile::tempdir().unwrap();
    let store =
        crate::storage::sqlite::SqliteMessageStore::open(&dir.path().join("hooks.db")).unwrap();
    store
        .upsert_lid_mapping("111222333444@lid", "56911112222@s.whatsapp.net")
        .unwrap();
    store
        .upsert_chat(crate::storage::sqlite::UpsertChat {
            jid: "56911112222@s.whatsapp.net",
            name: Some("Allowed"),
            last_message_time: Some(chrono::Utc::now()),
        })
        .unwrap();
    store
        .upsert_chat(crate::storage::sqlite::UpsertChat {
            jid: "56933334444@s.whatsapp.net",
            name: Some("Locked"),
            last_message_time: Some(chrono::Utc::now()),
        })
        .unwrap();
    store
        .set_chat_locked("56933334444@s.whatsapp.net", true)
        .unwrap();

    let policy =
        crate::domain::security::SecurityPolicy::new(false, Some("56911112222,56933334444"))
            .unwrap();
    let ctx = super::events::ProtocolEventContext {
        health: crate::domain::protocol::ProtocolHealth::new(
            crate::domain::protocol::VersionSource::AutoSwJs,
        ),
        store,
        pairing: std::sync::Arc::new(crate::domain::pairing::PairingHub::new()),
        qr_mode: crate::config::QrMode::None,
        browser: crate::domain::browser::BrowserChoice::Auto,
        browser_bin: None,
        browser_base_url: "http://127.0.0.1:18785".to_string(),
        session_db_path: dir.path().join("session.db"),
        stealth_presence: true,
        auto_reject_calls: false,
        chat_lock: std::sync::Arc::new(crate::domain::chat_lock::ChatLockHub::new()),
        security_policy: Some(policy.clone()),
        active_calls: std::sync::Arc::new(std::sync::RwLock::new(super::ActiveCallRegistry::new())),
        qr_visible: std::sync::atomic::AtomicBool::new(false),
        webhooks: None,
        webhook_policy: Some(policy),
    };

    assert!(super::events::is_webhook_allowed(
        &ctx,
        "111222333444@lid",
        &[],
        &[]
    ));
    assert!(!super::events::is_webhook_allowed(
        &ctx,
        "56933334444@s.whatsapp.net",
        &[],
        &[]
    ));
    assert!(!super::events::is_webhook_allowed(
        &ctx,
        "56955556666@s.whatsapp.net",
        &[],
        &[]
    ));
}

#[test]
fn private_temp_media_file_uses_0600_and_cleans_up_on_drop() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let tmp_path = {
        let (mut file, guard) =
            super::media_ops::create_private_temp_file(dir.path(), "wa_test").unwrap();
        file.write_all(b"secret media bytes").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(guard.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        guard.path().to_path_buf()
    };
    assert!(!tmp_path.exists());
}
