//! Builders converting stored [`MessageRecord`] metadata into forwardable protobuf payloads.

use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::domain::models::MessageRecord;
use crate::error::{AppError, AppResult};

struct ForwardMediaFields<'a> {
    url: &'a str,
    direct_path: &'a str,
    media_key: &'a [u8],
    file_sha256: &'a [u8],
    file_enc_sha256: &'a [u8],
    file_length: Option<u64>,
    mime: String,
    caption: Option<String>,
}

/// Builds a forwarded `wa::Message` protobuf from a persisted message record.
pub(in crate::adapters::whatsapp_native) fn build_forward_protobuf(
    record: &MessageRecord,
) -> AppResult<wa::Message> {
    if record.is_deleted {
        return Err(AppError::Validation(
            "cannot forward a deleted message".to_string(),
        ));
    }
    let mut ctx = wa::ContextInfo::default();
    ctx.is_forwarded = Some(true);
    ctx.forwarding_score = Some(1);

    if let Some(ref media_type) = record.media_type
        && let (Some(url), Some(dp), Some(mk), Some(sha), Some(enc_sha)) = (
            record.media_url.as_deref(),
            record.direct_path.as_deref(),
            record.media_key.as_deref(),
            record.file_sha256.as_deref(),
            record.file_enc_sha256.as_deref(),
        )
    {
        let fields = ForwardMediaFields {
            url,
            direct_path: dp,
            media_key: mk,
            file_sha256: sha,
            file_enc_sha256: enc_sha,
            file_length: record.file_length,
            mime: record
                .mime_type
                .clone()
                .unwrap_or_else(|| "application/octet-stream".to_string()),
            caption: (!record.content.is_empty()).then(|| record.content.clone()),
        };
        return match media_type.as_str() {
            "image" => Ok(build_forward_image(fields, ctx)),
            "video" => Ok(build_forward_video(fields, ctx)),
            "audio" => Ok(build_forward_audio(fields, ctx)),
            "sticker" => Ok(build_forward_sticker(record, fields, ctx)),
            _ => Ok(build_forward_document(record, fields, ctx)),
        };
    }

    build_forward_text(record, ctx)
}

fn build_forward_image(fields: ForwardMediaFields<'_>, ctx: wa::ContextInfo) -> wa::Message {
    let mut img = wa::message::ImageMessage::default();
    img.url = Some(fields.url.to_string());
    img.direct_path = Some(fields.direct_path.to_string());
    img.media_key = Some(fields.media_key.to_vec());
    img.file_sha256 = Some(fields.file_sha256.to_vec());
    img.file_enc_sha256 = Some(fields.file_enc_sha256.to_vec());
    img.file_length = fields.file_length;
    img.mimetype = Some(fields.mime);
    img.caption = fields.caption;
    img.context_info = MessageField::some(ctx);
    let mut msg = wa::Message::default();
    msg.image_message = MessageField::some(img);
    msg
}

fn build_forward_video(fields: ForwardMediaFields<'_>, ctx: wa::ContextInfo) -> wa::Message {
    let mut vid = wa::message::VideoMessage::default();
    vid.url = Some(fields.url.to_string());
    vid.direct_path = Some(fields.direct_path.to_string());
    vid.media_key = Some(fields.media_key.to_vec());
    vid.file_sha256 = Some(fields.file_sha256.to_vec());
    vid.file_enc_sha256 = Some(fields.file_enc_sha256.to_vec());
    vid.file_length = fields.file_length;
    vid.mimetype = Some(fields.mime);
    vid.caption = fields.caption;
    vid.context_info = MessageField::some(ctx);
    let mut msg = wa::Message::default();
    msg.video_message = MessageField::some(vid);
    msg
}

fn build_forward_audio(fields: ForwardMediaFields<'_>, ctx: wa::ContextInfo) -> wa::Message {
    let mut aud = wa::message::AudioMessage::default();
    aud.url = Some(fields.url.to_string());
    aud.direct_path = Some(fields.direct_path.to_string());
    aud.media_key = Some(fields.media_key.to_vec());
    aud.file_sha256 = Some(fields.file_sha256.to_vec());
    aud.file_enc_sha256 = Some(fields.file_enc_sha256.to_vec());
    aud.file_length = fields.file_length;
    aud.mimetype = Some(fields.mime);
    aud.context_info = MessageField::some(ctx);
    let mut msg = wa::Message::default();
    msg.audio_message = MessageField::some(aud);
    msg
}

fn build_forward_sticker(
    record: &MessageRecord,
    fields: ForwardMediaFields<'_>,
    ctx: wa::ContextInfo,
) -> wa::Message {
    let mut stk = wa::message::StickerMessage::default();
    stk.url = Some(fields.url.to_string());
    stk.direct_path = Some(fields.direct_path.to_string());
    stk.media_key = Some(fields.media_key.to_vec());
    stk.file_sha256 = Some(fields.file_sha256.to_vec());
    stk.file_enc_sha256 = Some(fields.file_enc_sha256.to_vec());
    stk.file_length = fields.file_length;
    stk.mimetype = Some(fields.mime);
    stk.context_info = MessageField::some(ctx);
    let companion = build_companion_sticker_audio(record);
    let has_audio = companion.is_some();
    if let Some(aud) = companion {
        stk.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
            aud,
        )));
    }
    let mut msg = wa::Message::default();
    msg.sticker_message = MessageField::some(stk);
    if has_audio {
        let mut fp = wa::message::FutureProofMessage::default();
        fp.message = MessageField::some(msg);
        let mut outer = wa::Message::default();
        outer.audio_sticker_message = MessageField::some(fp);
        return outer;
    }
    msg
}

fn build_companion_sticker_audio(record: &MessageRecord) -> Option<wa::message::AudioMessage> {
    let sa = record.sticker_audio.as_ref()?;
    let (a_url, a_dp, a_mk, a_sha, a_enc) = (
        sa.url.as_ref()?,
        sa.direct_path.as_ref()?,
        sa.media_key.as_ref()?,
        sa.file_sha256.as_ref()?,
        sa.file_enc_sha256.as_ref()?,
    );
    let mut aud = wa::message::AudioMessage::default();
    aud.url = Some(a_url.clone());
    aud.direct_path = Some(a_dp.clone());
    aud.media_key = Some(a_mk.clone());
    aud.file_sha256 = Some(a_sha.clone());
    aud.file_enc_sha256 = Some(a_enc.clone());
    aud.file_length = sa.file_length;
    aud.media_key_timestamp = sa.media_key_timestamp;
    aud.seconds = sa.seconds;
    aud.mimetype = Some(
        sa.mime_type
            .clone()
            .unwrap_or_else(|| "audio/ogg; codecs=opus".to_string()),
    );
    aud.ptt = Some(false);
    Some(aud)
}

fn build_forward_document(
    record: &MessageRecord,
    fields: ForwardMediaFields<'_>,
    ctx: wa::ContextInfo,
) -> wa::Message {
    let fname = record
        .filename
        .clone()
        .unwrap_or_else(|| "file".to_string());
    let mut doc = wa::message::DocumentMessage::default();
    doc.url = Some(fields.url.to_string());
    doc.direct_path = Some(fields.direct_path.to_string());
    doc.media_key = Some(fields.media_key.to_vec());
    doc.file_sha256 = Some(fields.file_sha256.to_vec());
    doc.file_enc_sha256 = Some(fields.file_enc_sha256.to_vec());
    doc.file_length = fields.file_length;
    doc.mimetype = Some(fields.mime);
    doc.file_name = Some(fname.clone());
    doc.title = Some(fname);
    doc.caption = fields.caption;
    doc.context_info = MessageField::some(ctx);
    let mut msg = wa::Message::default();
    msg.document_message = MessageField::some(doc);
    msg
}

fn build_forward_text(record: &MessageRecord, ctx: wa::ContextInfo) -> AppResult<wa::Message> {
    if record.content.trim().is_empty() {
        return Err(AppError::Validation(
            "source message has neither text nor forwardable CDN media".to_string(),
        ));
    }
    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some(record.content.clone());
    ext.context_info = MessageField::some(ctx);
    let mut msg = wa::Message::default();
    msg.extended_text_message = MessageField::some(ext);
    Ok(msg)
}
