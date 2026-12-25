//! Media classification, safe filename sanitization, magic-byte/RIFF detection, and
//! outbound protobuf media/sticker builders.

pub mod detect;
pub mod proto;

pub use detect::{
    detect_media, download_filename, extension_for_mime, is_animated_webp, sanitize_filename,
};
pub use proto::{
    MediaCategory, MediaInfo, UploadedMediaMeta, build_media_message,
    build_media_message_with_context, build_sticker_message, build_sticker_message_with_audio,
    force_document_category, wrap_view_once,
};

#[cfg(test)]
mod tests {
    use std::path::Path;

    use whatsapp_rust::waproto::whatsapp as wa;

    use super::*;

    fn sample_upload() -> UploadedMediaMeta {
        UploadedMediaMeta {
            url: "https://mmg.whatsapp.net/v/t62.7119-24/abc".to_string(),
            direct_path: "/v/t62.7119-24/abc".to_string(),
            media_key: vec![1; 32],
            file_sha256: vec![2; 32],
            file_enc_sha256: vec![3; 32],
            file_length: 4096,
            media_key_timestamp: 1_700_000_000,
            streaming_sidecar: Some(vec![9; 16]),
        }
    }

    #[test]
    fn download_filename_preserves_or_derives_mime_extensions() {
        assert_eq!(
            download_filename(None, Some("image/jpeg"), "image"),
            "image.jpg"
        );
        assert_eq!(
            download_filename(None, Some("audio/ogg; codecs=opus"), "audio"),
            "audio.ogg"
        );
        assert_eq!(
            download_filename(None, Some("image/webp"), "sticker"),
            "sticker.webp"
        );
        assert_eq!(
            download_filename(Some("informe"), Some("application/pdf"), "document"),
            "informe.pdf"
        );
        assert_eq!(
            download_filename(Some("../../secret/report.xlsx"), None, "document"),
            "report.xlsx"
        );
        assert_eq!(
            download_filename(Some("factura.html"), Some("image/jpeg"), "image"),
            "factura.jpg"
        );
        assert_eq!(
            download_filename(Some("script.svg"), Some("application/pdf"), "document"),
            "script.pdf"
        );
        assert_eq!(
            download_filename(Some("payload.exe"), None, "document"),
            "payload.bin"
        );
    }

    #[test]
    fn detects_pdf_by_extension_and_magic_bytes() {
        let by_ext = detect_media(Path::new("/tmp/Sample_Manual.PDF"), b"");
        assert_eq!(by_ext.category, MediaCategory::Document);
        assert_eq!(by_ext.mime_type, "application/pdf");
        assert_eq!(by_ext.file_name, "Sample_Manual.PDF");

        let by_magic = detect_media(Path::new("/tmp/archivo_sin_extension"), b"%PDF-1.7\n");
        assert_eq!(by_magic.category, MediaCategory::Document);
        assert_eq!(by_magic.mime_type, "application/pdf");
    }

    #[test]
    fn detects_office_image_and_audio_formats() {
        assert_eq!(
            detect_media(Path::new("report.xlsx"), b"").mime_type,
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
        );
        assert_eq!(
            detect_media(Path::new("photo.png"), b"").category,
            MediaCategory::Image
        );
        assert_eq!(
            detect_media(Path::new("voice.ogg"), b"").mime_type,
            "audio/ogg; codecs=opus"
        );
        assert_eq!(
            detect_media(Path::new("unknown_bin"), b"\x89PNG\r\n\x1a\n").mime_type,
            "image/png"
        );
    }

    #[test]
    fn sanitizes_filenames_against_traversal_windows_names_and_length() {
        assert_eq!(sanitize_filename("../../secret/doc.pdf"), "doc.pdf");
        assert_eq!(sanitize_filename(".."), "file");
        assert_eq!(sanitize_filename(".hidden.txt"), "hidden.txt");
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_filename("lpt9"), "_lpt9");
        let long = format!("{}.pdf", "á".repeat(80));
        let sanitized = sanitize_filename(&long);
        assert!(sanitized.len() <= 120);
        assert!(sanitized.ends_with(".pdf"));
    }

    #[test]
    fn builds_document_message_with_filename_title_and_pdf_mime() {
        let info = detect_media(Path::new("/tmp/Sample_Guide.pdf"), b"%PDF-1.4");
        let msg = build_media_message(&info, Some("  Adjunto guía  "), sample_upload(), false);
        let doc = msg
            .document_message
            .as_option()
            .expect("document_message must be set");

        assert_eq!(doc.file_name.as_deref(), Some("Sample_Guide.pdf"));
        assert_eq!(doc.title.as_deref(), Some("Sample_Guide.pdf"));
        assert_eq!(doc.mimetype.as_deref(), Some("application/pdf"));
        assert_eq!(doc.caption.as_deref(), Some("Adjunto guía"));
        assert_eq!(doc.file_length, Some(4096));
    }

    #[test]
    fn builds_ptt_audio_message_with_sidecar() {
        let info = detect_media(Path::new("/tmp/note.ogg"), b"OggS");
        let msg = build_media_message(&info, None, sample_upload(), true);
        let aud = msg
            .audio_message
            .as_option()
            .expect("audio_message must be set");

        assert_eq!(aud.ptt, Some(true));
        assert_eq!(aud.mimetype.as_deref(), Some("audio/ogg; codecs=opus"));
        assert!(aud.streaming_sidecar.is_some());
    }

    #[test]
    fn wraps_view_once_and_builds_sticker_and_uncompressed_document() {
        let info = force_document_category(detect_media(
            Path::new("/tmp/raw.png"),
            b"\x89PNG\r\n\x1a\n",
        ));
        assert_eq!(info.category, MediaCategory::Document);
        assert_eq!(info.mime_type, "image/png");

        let img_info = detect_media(Path::new("/tmp/photo.jpg"), &[0xFF, 0xD8, 0xFF]);
        let img_vo = wrap_view_once(build_media_message(
            &img_info,
            Some("once"),
            sample_upload(),
            false,
        ));
        let inner_img = img_vo
            .view_once_message_v2
            .as_option()
            .and_then(|f| f.message.as_option())
            .and_then(|m| m.image_message.as_option())
            .expect("wrapped view_once image");
        assert_eq!(inner_img.view_once, Some(true));

        let aud_info = detect_media(Path::new("/tmp/note.ogg"), b"OggS");
        let aud_vo = wrap_view_once(build_media_message(&aud_info, None, sample_upload(), true));
        let inner_aud = aud_vo
            .view_once_message_v2_extension
            .as_option()
            .and_then(|f| f.message.as_option())
            .and_then(|m| m.audio_message.as_option())
            .expect("wrapped view_once audio");
        assert_eq!(inner_aud.view_once, Some(true));

        let mut anim_webp =
            b"RIFF\x20\x00\x00\x00WEBPVP8X\x0a\x00\x00\x00\x02\x00\x00\x00".to_vec();
        anim_webp.resize(30, 0);
        assert!(is_animated_webp(&anim_webp));

        let mut fake_anim = b"RIFF\x24\x00\x00\x00WEBPICCP\x0c\x00\x00\x00xxxxANIMxxxx".to_vec();
        fake_anim.resize(40, 0);
        assert!(!is_animated_webp(&fake_anim));

        let stk_msg = build_sticker_message(sample_upload(), true, None);
        let stk = stk_msg
            .sticker_message
            .as_option()
            .expect("sticker_message");
        assert_eq!(stk.mimetype.as_deref(), Some("image/webp"));
        assert_eq!(stk.is_animated, Some(true));
        assert!(stk.audio.is_none());

        let aud_stk_msg = build_sticker_message_with_audio(
            sample_upload(),
            true,
            Some((sample_upload(), "audio/ogg; codecs=opus")),
            None,
        );
        let wrapped_stk = aud_stk_msg
            .audio_sticker_message
            .as_option()
            .and_then(|fp| fp.message.as_option())
            .and_then(|m| m.sticker_message.as_option())
            .expect("audio_sticker_message -> sticker_message");
        assert_eq!(wrapped_stk.mimetype.as_deref(), Some("image/webp"));
        assert_eq!(wrapped_stk.is_animated, Some(true));
        match wrapped_stk.audio.as_ref() {
            Some(wa::message::sticker_message::Audio::AudioMessage(aud)) => {
                assert_eq!(aud.mimetype.as_deref(), Some("audio/ogg; codecs=opus"));
                assert_eq!(aud.ptt, Some(false));
            }
            other => panic!("expected embedded AudioMessage in sticker, got {other:?}"),
        }
    }
}
