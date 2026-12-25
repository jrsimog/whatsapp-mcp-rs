use serde::{Deserialize, Serialize};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::waproto::whatsapp as wa;

/// High-level WhatsApp media classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaCategory {
    Image,
    Video,
    Audio,
    Document,
}

impl MediaCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Document => "document",
        }
    }

    pub fn to_wa_media_type(self) -> MediaType {
        match self {
            Self::Image => MediaType::Image,
            Self::Video => MediaType::Video,
            Self::Audio => MediaType::Audio,
            Self::Document => MediaType::Document,
        }
    }
}

/// Resolved media classification, canonical MIME type, and safe file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaInfo {
    pub category: MediaCategory,
    pub mime_type: String,
    pub file_name: String,
}

/// Upload metadata needed to construct outbound encrypted protobuf media messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedMediaMeta {
    pub url: String,
    pub direct_path: String,
    pub media_key: Vec<u8>,
    pub file_sha256: Vec<u8>,
    pub file_enc_sha256: Vec<u8>,
    pub file_length: u64,
    pub media_key_timestamp: i64,
    pub streaming_sidecar: Option<Vec<u8>>,
}

/// Builds a `wa::Message` protobuf payload for image, video, audio, or document uploads.
pub fn build_media_message(
    info: &MediaInfo,
    caption: Option<&str>,
    upload: UploadedMediaMeta,
    as_voice_note: bool,
) -> wa::Message {
    build_media_message_with_context(info, caption, upload, as_voice_note, None)
}

/// Builds a `wa::Message` protobuf payload for image, video, audio, or document uploads
/// with an optional quoted-message `ContextInfo`.
pub fn build_media_message_with_context(
    info: &MediaInfo,
    caption: Option<&str>,
    upload: UploadedMediaMeta,
    as_voice_note: bool,
    context_info: Option<wa::ContextInfo>,
) -> wa::Message {
    let caption = caption
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut msg = wa::Message::default();
    match info.category {
        MediaCategory::Image => {
            msg.image_message =
                MessageField::some(build_image_msg(info, caption, upload, context_info));
        }
        MediaCategory::Video => {
            msg.video_message =
                MessageField::some(build_video_msg(info, caption, upload, context_info));
        }
        MediaCategory::Audio => {
            msg.audio_message =
                MessageField::some(build_audio_msg(info, upload, as_voice_note, context_info));
        }
        MediaCategory::Document => {
            msg.document_message =
                MessageField::some(build_document_msg(info, caption, upload, context_info));
        }
    }
    msg
}

fn build_image_msg(
    info: &MediaInfo,
    caption: Option<String>,
    upload: UploadedMediaMeta,
    context_info: Option<wa::ContextInfo>,
) -> wa::message::ImageMessage {
    let mut img = wa::message::ImageMessage::default();
    img.url = Some(upload.url);
    img.direct_path = Some(upload.direct_path);
    img.media_key = Some(upload.media_key);
    img.file_sha256 = Some(upload.file_sha256);
    img.file_enc_sha256 = Some(upload.file_enc_sha256);
    img.file_length = Some(upload.file_length);
    img.media_key_timestamp = Some(upload.media_key_timestamp);
    img.mimetype = Some(info.mime_type.clone());
    img.caption = caption;
    if let Some(ctx) = context_info {
        img.context_info = MessageField::some(ctx);
    }
    img
}

fn build_video_msg(
    info: &MediaInfo,
    caption: Option<String>,
    upload: UploadedMediaMeta,
    context_info: Option<wa::ContextInfo>,
) -> wa::message::VideoMessage {
    let mut vid = wa::message::VideoMessage::default();
    vid.url = Some(upload.url);
    vid.direct_path = Some(upload.direct_path);
    vid.media_key = Some(upload.media_key);
    vid.file_sha256 = Some(upload.file_sha256);
    vid.file_enc_sha256 = Some(upload.file_enc_sha256);
    vid.file_length = Some(upload.file_length);
    vid.media_key_timestamp = Some(upload.media_key_timestamp);
    vid.mimetype = Some(info.mime_type.clone());
    vid.caption = caption;
    vid.streaming_sidecar = upload.streaming_sidecar;
    if let Some(ctx) = context_info {
        vid.context_info = MessageField::some(ctx);
    }
    vid
}

fn build_audio_msg(
    info: &MediaInfo,
    upload: UploadedMediaMeta,
    as_voice_note: bool,
    context_info: Option<wa::ContextInfo>,
) -> wa::message::AudioMessage {
    let mut aud = wa::message::AudioMessage::default();
    aud.url = Some(upload.url);
    aud.direct_path = Some(upload.direct_path);
    aud.media_key = Some(upload.media_key);
    aud.file_sha256 = Some(upload.file_sha256);
    aud.file_enc_sha256 = Some(upload.file_enc_sha256);
    aud.file_length = Some(upload.file_length);
    aud.media_key_timestamp = Some(upload.media_key_timestamp);
    aud.mimetype = Some(info.mime_type.clone());
    aud.ptt = Some(as_voice_note);
    aud.streaming_sidecar = upload.streaming_sidecar;
    if let Some(ctx) = context_info {
        aud.context_info = MessageField::some(ctx);
    }
    aud
}

fn build_document_msg(
    info: &MediaInfo,
    caption: Option<String>,
    upload: UploadedMediaMeta,
    context_info: Option<wa::ContextInfo>,
) -> wa::message::DocumentMessage {
    let mut doc = wa::message::DocumentMessage::default();
    doc.url = Some(upload.url);
    doc.direct_path = Some(upload.direct_path);
    doc.media_key = Some(upload.media_key);
    doc.file_sha256 = Some(upload.file_sha256);
    doc.file_enc_sha256 = Some(upload.file_enc_sha256);
    doc.file_length = Some(upload.file_length);
    doc.media_key_timestamp = Some(upload.media_key_timestamp);
    doc.mimetype = Some(info.mime_type.clone());
    doc.file_name = Some(info.file_name.clone());
    doc.title = Some(info.file_name.clone());
    doc.caption = caption;
    if let Some(ctx) = context_info {
        doc.context_info = MessageField::some(ctx);
    }
    doc
}

/// Overrides any detected image, video, or audio classification so the file is uploaded and
/// delivered uncompressed as an original WhatsApp document attachment.
pub fn force_document_category(mut info: MediaInfo) -> MediaInfo {
    info.category = MediaCategory::Document;
    info
}

/// Wraps an image, video, or voice-note `wa::Message` inside WhatsApp's `ViewOnce` envelope.
pub fn wrap_view_once(mut msg: wa::Message) -> wa::Message {
    let is_audio = if let Some(mut img) = msg.image_message.as_option().cloned() {
        img.view_once = Some(true);
        msg.image_message = MessageField::some(img);
        false
    } else if let Some(mut vid) = msg.video_message.as_option().cloned() {
        vid.view_once = Some(true);
        msg.video_message = MessageField::some(vid);
        false
    } else if let Some(mut aud) = msg.audio_message.as_option().cloned() {
        aud.view_once = Some(true);
        msg.audio_message = MessageField::some(aud);
        true
    } else {
        return msg;
    };

    let mut fp = wa::message::FutureProofMessage::default();
    fp.message = MessageField::some(msg);
    let mut outer = wa::Message::default();
    if is_audio {
        outer.view_once_message_v2_extension = MessageField::some(fp);
    } else {
        outer.view_once_message_v2 = MessageField::some(fp);
    }
    outer
}

/// Builds a `wa::Message` protobuf payload for a WebP sticker (`StickerMessage`).
pub fn build_sticker_message(
    upload: UploadedMediaMeta,
    is_animated: bool,
    context_info: Option<wa::ContextInfo>,
) -> wa::Message {
    build_sticker_message_with_audio(upload, is_animated, None, context_info)
}

/// Builds a `wa::Message` protobuf payload for a static, animated, or audio WebP sticker.
pub fn build_sticker_message_with_audio(
    upload: UploadedMediaMeta,
    is_animated: bool,
    audio_upload: Option<(UploadedMediaMeta, &str)>,
    context_info: Option<wa::ContextInfo>,
) -> wa::Message {
    let mut stk = wa::message::StickerMessage::default();
    stk.url = Some(upload.url);
    stk.direct_path = Some(upload.direct_path);
    stk.media_key = Some(upload.media_key);
    stk.file_sha256 = Some(upload.file_sha256);
    stk.file_enc_sha256 = Some(upload.file_enc_sha256);
    stk.file_length = Some(upload.file_length);
    stk.media_key_timestamp = Some(upload.media_key_timestamp);
    stk.mimetype = Some("image/webp".to_string());
    stk.is_animated = Some(is_animated);
    let has_audio = if let Some((aud_meta, aud_mime)) = audio_upload {
        let mut aud = wa::message::AudioMessage::default();
        aud.url = Some(aud_meta.url);
        aud.direct_path = Some(aud_meta.direct_path);
        aud.media_key = Some(aud_meta.media_key);
        aud.file_sha256 = Some(aud_meta.file_sha256);
        aud.file_enc_sha256 = Some(aud_meta.file_enc_sha256);
        aud.file_length = Some(aud_meta.file_length);
        aud.media_key_timestamp = Some(aud_meta.media_key_timestamp);
        aud.mimetype = Some(aud_mime.to_string());
        aud.ptt = Some(false);
        aud.streaming_sidecar = aud_meta.streaming_sidecar;
        stk.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
            aud,
        )));
        true
    } else {
        false
    };
    if let Some(ctx) = context_info {
        stk.context_info = MessageField::some(ctx);
    }
    let mut inner = wa::Message::default();
    inner.sticker_message = MessageField::some(stk);
    if has_audio {
        let mut fp = wa::message::FutureProofMessage::default();
        fp.message = MessageField::some(inner);
        let mut outer = wa::Message::default();
        outer.audio_sticker_message = MessageField::some(fp);
        outer
    } else {
        inner
    }
}
