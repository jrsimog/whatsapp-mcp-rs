use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    tool, tool_router,
};

use super::args::{
    DeleteMessageArgs, DownloadMediaArgs, EditMessageArgs, ForwardMessageArgs, MarkReadArgs,
    ReactMessageArgs,
};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::security::PendingSendAction;

#[tool_router(router = media_actions_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Download decrypted media from a stored WhatsApp message (auto-recovers expired CDN links, optionally transcribes audio via Whisper, or returns inline image content for vision models).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn download_media(
        &self,
        Parameters(args): Parameters<DownloadMediaArgs>,
    ) -> Result<CallToolResult, McpError> {
        use crate::domain::media_inspector::{MediaInspectOptions, inspect_local_media};
        use crate::domain::security::protect_untrusted_content;

        const MAX_INLINE_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let include_locked = self.locked_chats_unlocked().await;
        let res = async {
            self.check_chat_read(&args.chat_jid)?;
            self.ensure_chat_visible(&args.chat_jid, include_locked)?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let want_transcribe = args.transcribe.unwrap_or(false);
            let want_inline_image = args.inline_image.unwrap_or(false);
            let want_extract_text = args.extract_text.unwrap_or(false);
            let want_inline_audio = args.inline_audio.unwrap_or(false);
            let mut out = self
                .gateway
                .download_media(&args.message_id, &args.chat_jid, want_transcribe)
                .await
                .map_err(to_mcp_err)?;

            let raw_transcript_for_inspect = out.transcript.clone();
            let mut security_report = None;
            if self.security.scrub_inbound
                && let Some(ref raw_transcript) = raw_transcript_for_inspect
            {
                let protected = protect_untrusted_content("audio_transcript", raw_transcript, true);
                out.transcript = Some(protected.wrapped_text);
                security_report = Some(protected.report);
            }

            let mut payload = serde_json::to_value(&out).map_err(|e| {
                McpError::internal_error(format!("failed serializing response: {e}"), None)
            })?;
            let mut blocks: Vec<ContentBlock> = Vec::new();
            let mut handled_inline = false;

            if (want_extract_text || want_inline_audio || want_inline_image || want_transcribe)
                && let Some(ref path_str) = out.file_path
            {
                let media_root = self.store_dir.join("media");
                let raw_path = std::path::Path::new(path_str);
                let opts = MediaInspectOptions {
                    extract_text: want_extract_text,
                    inline_visuals: want_inline_image,
                    inline_audio: want_inline_audio,
                    transcribe: want_transcribe,
                    max_pages: args.max_pages,
                    max_frames: args.max_frames,
                };
                if media_root.exists()
                    && let Ok(inspected) = inspect_local_media(
                        &self.store_dir,
                        &media_root,
                        raw_path,
                        out.mime_type.as_deref(),
                        raw_transcript_for_inspect.as_deref(),
                        &opts,
                    )
                    .await
                {
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "inspection".to_string(),
                            serde_json::to_value(&inspected.summary).unwrap_or_default(),
                        );
                    }
                    security_report = Some(inspected.summary.security);
                    for visual in inspected.inline_visuals {
                        blocks.push(ContentBlock::image(visual.base64_data, visual.mime_type));
                    }
                    if let Some(audio) = inspected.inline_audio {
                        blocks.push(ContentBlock::audio(audio.base64_data, audio.mime_type));
                    }
                    handled_inline = true;
                }
            }

            if !handled_inline
                && want_inline_image
                && let Some(ref path) = out.file_path
            {
                let mime = out
                    .mime_type
                    .as_deref()
                    .map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase())
                    .filter(|m| !m.is_empty())
                    .or_else(|| {
                        std::path::Path::new(path)
                            .extension()
                            .and_then(|e| e.to_str())
                            .and_then(|ext| match ext.to_ascii_lowercase().as_str() {
                                "jpg" | "jpeg" => Some("image/jpeg".to_string()),
                                "png" => Some("image/png".to_string()),
                                "webp" => Some("image/webp".to_string()),
                                "gif" => Some("image/gif".to_string()),
                                _ => None,
                            })
                    })
                    .unwrap_or_default();
                if mime.starts_with("image/")
                    && let Ok(meta) = tokio::fs::metadata(path).await
                    && meta.len() <= MAX_INLINE_IMAGE_BYTES
                    && let Ok(bytes) = tokio::fs::read(path).await
                {
                    blocks.push(ContentBlock::image(B64.encode(bytes), mime));
                    security_report
                        .get_or_insert_with(|| protect_untrusted_content("image", "", true).report);
                }
            }

            if want_inline_audio
                && let Some(ref aud_path_str) = out.audio_file_path
                && !blocks.iter().any(|b| b.as_audio().is_some())
            {
                let media_root = self.store_dir.join("media");
                if media_root.exists()
                    && let Ok(canon_aud) =
                        crate::domain::media_inspector::validate_media_path_within(
                            &media_root,
                            std::path::Path::new(aud_path_str),
                        )
                    && let Ok(meta) = tokio::fs::metadata(&canon_aud).await
                    && meta.len() <= MAX_INLINE_IMAGE_BYTES
                    && let Ok(aud_bytes) = tokio::fs::read(&canon_aud).await
                {
                    let aud_mime = out
                        .audio_mime_type
                        .as_deref()
                        .map(|m| m.split(';').next().unwrap_or(m).trim().to_ascii_lowercase())
                        .filter(|m| !m.is_empty())
                        .unwrap_or_else(|| "audio/ogg".to_string());
                    blocks.push(ContentBlock::audio(B64.encode(aud_bytes), aud_mime));
                    security_report
                        .get_or_insert_with(|| protect_untrusted_content("audio", "", true).report);
                }
            }

            if let Some(report) = security_report
                && let Some(obj) = payload.as_object_mut()
            {
                obj.entry("security".to_string())
                    .or_insert_with(|| serde_json::to_value(report).unwrap_or_default());
            }

            let text = serde_json::to_string(&payload).map_err(|e| {
                McpError::internal_error(format!("failed serializing response: {e}"), None)
            })?;
            blocks.insert(0, ContentBlock::text(text));

            Ok(CallToolResult::success(blocks))
        }
        .await;
        self.record_outcome("download_media", start, Some(&target), false, res)
    }

    #[tool(
        description = "React with an emoji to a WhatsApp message (pass empty string to remove your reaction).",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn react_message(
        &self,
        Parameters(args): Parameters<ReactMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let react_payload = format!("{}|{}", args.message_id, args.emoji);
            let in_flight = self
                .security
                .begin_outbound_mutation("react_message", &args.chat_jid, &react_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .react_message(
                    &args.chat_jid,
                    &args.message_id,
                    &args.emoji,
                    args.sender_jid.as_deref(),
                    args.from_me.unwrap_or(false),
                )
                .await
                .map_err(to_mcp_err)?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("react_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Edit the text of a previously sent WhatsApp message.",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn edit_message(
        &self,
        Parameters(args): Parameters<EditMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let edit_payload = format!("{}|{}", args.message_id, args.new_text);
            let in_flight = self
                .security
                .begin_outbound_mutation("edit_message", &args.chat_jid, &edit_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .edit_message(&args.chat_jid, &args.message_id, &args.new_text)
                .await
                .map_err(to_mcp_err)?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("edit_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Revoke/delete a WhatsApp message for everyone (your own, or as group admin with admin_sender_jid).",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn delete_message(
        &self,
        Parameters(args): Parameters<DeleteMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let norm = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;

            if self.security.confirm_send {
                let preview = format!("delete_message: {}", args.message_id);
                let draft = self
                    .stage_draft(
                        "delete_message",
                        &norm,
                        &preview,
                        PendingSendAction::DeleteMessage {
                            chat_jid: args.chat_jid,
                            message_id: args.message_id,
                            admin_sender_jid: args.admin_sender_jid,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let in_flight = self
                .security
                .begin_outbound_mutation("delete_message", &args.chat_jid, &args.message_id)
                .map_err(to_mcp_err)?;
            let out = self
                .gateway
                .delete_message(
                    &args.chat_jid,
                    &args.message_id,
                    args.admin_sender_jid.as_deref(),
                )
                .await
                .map_err(to_mcp_err)?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("delete_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Forward an existing stored text or media message to another recipient without re-uploading media.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn forward_message(
        &self,
        Parameters(args): Parameters<ForwardMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.target_recipient.clone();
        let res = async {
            self.check_chat_read(&args.source_chat_jid)?;
            self.check_chat_visible(&args.source_chat_jid).await?;
            self.check_write(&args.target_recipient)?;
            self.check_chat_visible(&args.target_recipient).await?;
            let _ = normalize_recipient(&args.source_chat_jid).map_err(to_mcp_err)?;
            let norm_target = normalize_recipient(&args.target_recipient).map_err(to_mcp_err)?;

            if self.security.confirm_send {
                let preview = format!("forward {} -> {norm_target}", args.message_id);
                let draft = self
                    .stage_draft(
                        "forward_message",
                        &norm_target,
                        &preview,
                        PendingSendAction::ForwardMessage {
                            source_chat_jid: args.source_chat_jid,
                            message_id: args.message_id,
                            target_recipient: args.target_recipient,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let fwd_payload = format!("{}|{}", args.source_chat_jid, args.message_id);
            let in_flight = self
                .security
                .begin_outbound_mutation("forward_message", &args.target_recipient, &fwd_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(self.gateway.forward_message(
                    &args.source_chat_jid,
                    &args.message_id,
                    &args.target_recipient,
                ))
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("forward_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Send read receipts for one or more WhatsApp message IDs in a chat.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn mark_read(
        &self,
        Parameters(args): Parameters<MarkReadArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.chat_jid.clone();
        let res = async {
            self.check_write(&args.chat_jid)?;
            self.check_chat_visible(&args.chat_jid).await?;
            let _ = normalize_recipient(&args.chat_jid).map_err(to_mcp_err)?;
            let out = self
                .gateway
                .mark_read(
                    &args.chat_jid,
                    &args.message_ids,
                    args.sender_jid.as_deref(),
                )
                .await
                .map_err(to_mcp_err)?;
            json_ok(&out)
        }
        .await;
        self.record_outcome("mark_read", start, Some(&target), true, res)
    }

    // --- Block 2A: Chat & Message Organization ---
}
