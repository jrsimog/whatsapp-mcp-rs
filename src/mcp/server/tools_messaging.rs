//! Outbound messaging and two-step `--confirm-send` tools slice.

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{
    ConfirmSendArgs, SendAudioMessageArgs, SendContactArgs, SendFileArgs, SendLocationArgs,
    SendMessageArgs, SendPollArgs,
};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::security::PendingSendAction;
use crate::storage::sqlite::EnqueueScheduledMessage;

#[tool_router(router = messaging_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Send a text message to a WhatsApp phone number or JID, optionally quoting a message, mentioning users, or showing typing indicator.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_message(
        &self,
        Parameters(args): Parameters<SendMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            self.check_reply_quote(&args.recipient, args.reply_to_message_id.as_deref())
                .await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let mentions = args.mentions.unwrap_or_default();
            let typing_seconds = args.typing_seconds.unwrap_or(0);

            if self.security.confirm_send {
                let preview = args.message.clone();
                let draft = self
                    .stage_draft(
                        "send_message",
                        &norm,
                        &preview,
                        PendingSendAction::SendText {
                            recipient: args.recipient,
                            message: args.message,
                            reply_to_message_id: args.reply_to_message_id,
                            mentions,
                            typing_seconds,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let in_flight = self
                .security
                .begin_outbound_mutation("send_message", &args.recipient, &args.message)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(self.gateway.send_text(
                    &args.recipient,
                    &args.message,
                    args.reply_to_message_id.as_deref(),
                    &mentions,
                    typing_seconds,
                ))
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Send an image, video, audio, or document file (including uncompressed as_document or ephemeral view_once) via WhatsApp.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_file(
        &self,
        Parameters(args): Parameters<SendFileArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            self.check_reply_quote(&args.recipient, args.reply_to_message_id.as_deref())
                .await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let canon = self
                .security
                .check_send_file_allowed(&args.media_path)
                .map_err(to_mcp_err)?;
            let safe_path = canon.to_string_lossy().to_string();
            let as_document = args.as_document.unwrap_or(false);
            let view_once = args.view_once.unwrap_or(false);
            if as_document && view_once {
                return Err(McpError::invalid_params(
                    "as_document and view_once cannot both be true",
                    None,
                ));
            }

            if self.security.confirm_send {
                let preview = format!("file: {safe_path}");
                let draft = self
                    .stage_draft(
                        "send_file",
                        &norm,
                        &preview,
                        PendingSendAction::SendFile {
                            recipient: args.recipient,
                            media_path: safe_path,
                            caption: args.caption,
                            reply_to_message_id: args.reply_to_message_id,
                            as_document,
                            view_once,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let dedup_payload = format!(
                "{}|{}|{}|{as_document}|{view_once}",
                safe_path,
                args.caption.as_deref().unwrap_or(""),
                args.reply_to_message_id.as_deref().unwrap_or("")
            );
            let in_flight = self
                .security
                .begin_outbound_mutation("send_file", &args.recipient, &dedup_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(self.gateway.send_file_with_options(
                    &args.recipient,
                    &safe_path,
                    args.caption.as_deref(),
                    args.reply_to_message_id.as_deref(),
                    as_document,
                    view_once,
                ))
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_file", start, Some(&target), true, res)
    }

    #[tool(
        description = "Send an audio file as a WhatsApp voice message (Ogg Opus PTT), optionally quoting a message or as view_once.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_audio_message(
        &self,
        Parameters(args): Parameters<SendAudioMessageArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            self.check_reply_quote(&args.recipient, args.reply_to_message_id.as_deref())
                .await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let canon = self
                .security
                .check_send_file_allowed(&args.media_path)
                .map_err(to_mcp_err)?;
            let safe_path = canon.to_string_lossy().to_string();
            let view_once = args.view_once.unwrap_or(false);

            if self.security.confirm_send {
                let preview = format!("audio: {safe_path}");
                let draft = self
                    .stage_draft(
                        "send_audio_message",
                        &norm,
                        &preview,
                        PendingSendAction::SendAudio {
                            recipient: args.recipient,
                            media_path: safe_path,
                            reply_to_message_id: args.reply_to_message_id,
                            view_once,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let dedup_payload = format!(
                "{}|{}|{view_once}",
                safe_path,
                args.reply_to_message_id.as_deref().unwrap_or("")
            );
            let in_flight = self
                .security
                .begin_outbound_mutation("send_audio_message", &args.recipient, &dedup_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(self.gateway.send_audio_with_options(
                    &args.recipient,
                    &safe_path,
                    args.reply_to_message_id.as_deref(),
                    view_once,
                ))
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_audio_message", start, Some(&target), true, res)
    }

    #[tool(
        description = "Create and send an interactive WhatsApp poll (2 to 12 options) to a person or group.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_poll(
        &self,
        Parameters(args): Parameters<SendPollArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            let count = args.selectable_count.unwrap_or(1);

            if self.security.confirm_send {
                let preview = format!("poll: {} ({})", args.question, args.options.join(" | "));
                let draft = self
                    .stage_draft(
                        "send_poll",
                        &norm,
                        &preview,
                        PendingSendAction::SendPoll {
                            recipient: args.recipient,
                            question: args.question,
                            options: args.options,
                            selectable_count: count,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let poll_payload = format!("{}|{}|{count}", args.question, args.options.join("|"));
            let in_flight = self
                .security
                .begin_outbound_mutation("send_poll", &args.recipient, &poll_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(self.gateway.send_poll(
                    &args.recipient,
                    &args.question,
                    &args.options,
                    count,
                ))
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_poll", start, Some(&target), true, res)
    }

    #[tool(
        description = "Send a geographic location pin (latitude, longitude, optional place name and address) via WhatsApp.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_location(
        &self,
        Parameters(args): Parameters<SendLocationArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            if !args.latitude.is_finite() || !(-90.0..=90.0).contains(&args.latitude) {
                return Err(McpError::invalid_params(
                    "latitude must be between -90 and 90",
                    None,
                ));
            }
            if !args.longitude.is_finite() || !(-180.0..=180.0).contains(&args.longitude) {
                return Err(McpError::invalid_params(
                    "longitude must be between -180 and 180",
                    None,
                ));
            }

            if self.security.confirm_send {
                let label = args.name.as_deref().unwrap_or("location");
                let preview = format!(
                    "location: {label} ({:.6}, {:.6})",
                    args.latitude, args.longitude
                );
                let draft = self
                    .stage_draft(
                        "send_location",
                        &norm,
                        &preview,
                        PendingSendAction::SendLocation {
                            recipient: args.recipient,
                            latitude: args.latitude,
                            longitude: args.longitude,
                            name: args.name,
                            address: args.address,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let loc_payload = format!(
                "{:.6},{:.6}|{}|{}",
                args.latitude,
                args.longitude,
                args.name.as_deref().unwrap_or(""),
                args.address.as_deref().unwrap_or("")
            );
            let in_flight = self
                .security
                .begin_outbound_mutation("send_location", &args.recipient, &loc_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(self.gateway.send_location(
                    &args.recipient,
                    args.latitude,
                    args.longitude,
                    args.name.as_deref(),
                    args.address.as_deref(),
                ))
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_location", start, Some(&target), true, res)
    }

    #[tool(
        description = "Share a WhatsApp contact card (vCard 3.0) with display name, phone number, and optional organization.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_contact(
        &self,
        Parameters(args): Parameters<SendContactArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            if args.display_name.trim().is_empty() {
                return Err(McpError::invalid_params(
                    "display_name must not be empty",
                    None,
                ));
            }

            if self.security.confirm_send {
                let preview = format!("contact: {} ({})", args.display_name, args.phone_number);
                let draft = self
                    .stage_draft(
                        "send_contact",
                        &norm,
                        &preview,
                        PendingSendAction::SendContact {
                            recipient: args.recipient,
                            display_name: args.display_name,
                            phone_number: args.phone_number,
                            organization: args.organization,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let contact_payload = format!(
                "{}|{}|{}",
                args.display_name,
                args.phone_number,
                args.organization.as_deref().unwrap_or("")
            );
            let in_flight = self
                .security
                .begin_outbound_mutation("send_contact", &args.recipient, &contact_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(self.gateway.send_contact(
                    &args.recipient,
                    &args.display_name,
                    &args.phone_number,
                    args.organization.as_deref(),
                ))
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_contact", start, Some(&target), true, res)
    }

    #[tool(
        description = "Confirm and execute a previously staged outbound action using its single-use confirm_token (when --confirm-send is enabled).",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn confirm_send(
        &self,
        Parameters(args): Parameters<ConfirmSendArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let mut target_label = None;
        let res = async {
            let action = self
                .pending_sends
                .take(&args.confirm_token)
                .map_err(to_mcp_err)?;
            match action {
                PendingSendAction::SendText {
                    recipient,
                    message,
                    reply_to_message_id,
                    mentions,
                    typing_seconds,
                } => {
                    target_label = Some(recipient.clone());
                    self.check_write(&recipient)?;
                    self.check_chat_visible(&recipient).await?;
                    self.check_reply_quote(&recipient, reply_to_message_id.as_deref())
                        .await?;
                    let out = self
                        .dispatch_outbound(self.gateway.send_text(
                            &recipient,
                            &message,
                            reply_to_message_id.as_deref(),
                            &mentions,
                            typing_seconds,
                        ))
                        .await?;
                    json_ok(&out)
                }
                PendingSendAction::SendFile {
                    recipient,
                    media_path,
                    caption,
                    reply_to_message_id,
                    as_document,
                    view_once,
                } => {
                    target_label = Some(recipient.clone());
                    self.check_write(&recipient)?;
                    self.check_chat_visible(&recipient).await?;
                    self.check_reply_quote(&recipient, reply_to_message_id.as_deref())
                        .await?;
                    let canon = self
                        .security
                        .check_send_file_allowed(&media_path)
                        .map_err(to_mcp_err)?;
                    let out = self
                        .dispatch_outbound(self.gateway.send_file_with_options(
                            &recipient,
                            &canon.to_string_lossy(),
                            caption.as_deref(),
                            reply_to_message_id.as_deref(),
                            as_document,
                            view_once,
                        ))
                        .await?;
                    json_ok(&out)
                }
                PendingSendAction::SendAudio {
                    recipient,
                    media_path,
                    reply_to_message_id,
                    view_once,
                } => {
                    target_label = Some(recipient.clone());
                    self.check_write(&recipient)?;
                    self.check_chat_visible(&recipient).await?;
                    self.check_reply_quote(&recipient, reply_to_message_id.as_deref())
                        .await?;
                    let canon = self
                        .security
                        .check_send_file_allowed(&media_path)
                        .map_err(to_mcp_err)?;
                    let out = self
                        .dispatch_outbound(self.gateway.send_audio_with_options(
                            &recipient,
                            &canon.to_string_lossy(),
                            reply_to_message_id.as_deref(),
                            view_once,
                        ))
                        .await?;
                    json_ok(&out)
                }
                PendingSendAction::SendSticker {
                    recipient,
                    media_path,
                    audio_path,
                    reply_to_message_id,
                } => {
                    target_label = Some(recipient.clone());
                    self.check_write(&recipient)?;
                    self.check_chat_visible(&recipient).await?;
                    self.check_reply_quote(&recipient, reply_to_message_id.as_deref())
                        .await?;
                    let canon = self
                        .security
                        .check_send_file_allowed(&media_path)
                        .map_err(to_mcp_err)?;
                    let canon_audio = match audio_path.as_deref() {
                        Some(aud) => Some(
                            self.security
                                .check_send_file_allowed(aud)
                                .map_err(to_mcp_err)?
                                .to_string_lossy()
                                .to_string(),
                        ),
                        None => None,
                    };
                    let out = self
                        .dispatch_outbound(self.gateway.send_sticker(
                            &recipient,
                            &canon.to_string_lossy(),
                            canon_audio.as_deref(),
                            reply_to_message_id.as_deref(),
                        ))
                        .await?;
                    json_ok(&out)
                }
                PendingSendAction::ScheduleText {
                    recipient,
                    message,
                    send_at,
                    reply_to_message_id,
                    mentions,
                } => {
                    target_label = Some(recipient.clone());
                    self.check_write(&recipient)?;
                    self.check_chat_visible(&recipient).await?;
                    self.check_reply_quote(&recipient, reply_to_message_id.as_deref())
                        .await?;
                    let norm = normalize_recipient(&recipient).map_err(to_mcp_err)?;
                    let include_locked = self.locked_chats_unlocked().await;
                    let rec_name = self.store.resolve_display_name(&norm, include_locked);
                    let row = self
                        .store
                        .enqueue_scheduled_message(EnqueueScheduledMessage {
                            recipient: &norm,
                            recipient_name: rec_name.as_deref(),
                            message: &message,
                            reply_to_message_id: reply_to_message_id.as_deref(),
                            mentions: &mentions,
                            send_at,
                        })
                        .map_err(to_mcp_err)?;
                    json_ok(&self.scrub_scheduled_record(row))
                }
                PendingSendAction::ForwardMessage {
                    source_chat_jid,
                    message_id,
                    target_recipient,
                } => {
                    target_label = Some(target_recipient.clone());
                    self.check_chat_read(&source_chat_jid)?;
                    self.check_chat_visible(&source_chat_jid).await?;
                    self.check_write(&target_recipient)?;
                    self.check_chat_visible(&target_recipient).await?;
                    let out = self
                        .dispatch_outbound(self.gateway.forward_message(
                            &source_chat_jid,
                            &message_id,
                            &target_recipient,
                        ))
                        .await?;
                    json_ok(&out)
                }
                PendingSendAction::SendPoll {
                    recipient,
                    question,
                    options,
                    selectable_count,
                } => {
                    target_label = Some(recipient.clone());
                    self.check_write(&recipient)?;
                    self.check_chat_visible(&recipient).await?;
                    let out = self
                        .dispatch_outbound(self.gateway.send_poll(
                            &recipient,
                            &question,
                            &options,
                            selectable_count,
                        ))
                        .await?;
                    json_ok(&out)
                }
                PendingSendAction::DeleteMessage {
                    chat_jid,
                    message_id,
                    admin_sender_jid,
                } => {
                    target_label = Some(chat_jid.clone());
                    self.check_write(&chat_jid)?;
                    self.check_chat_visible(&chat_jid).await?;
                    let out = self
                        .gateway
                        .delete_message(&chat_jid, &message_id, admin_sender_jid.as_deref())
                        .await
                        .map_err(to_mcp_err)?;
                    json_ok(&out)
                }
                PendingSendAction::ClearChat {
                    chat_jid,
                    delete_starred,
                    delete_media,
                } => {
                    target_label = Some(chat_jid.clone());
                    self.check_write(&chat_jid)?;
                    self.check_chat_visible(&chat_jid).await?;
                    let out = self
                        .gateway
                        .clear_chat(&chat_jid, delete_starred, delete_media)
                        .await
                        .map_err(to_mcp_err)?;
                    json_ok(&out)
                }
                PendingSendAction::DeleteChat {
                    chat_jid,
                    delete_media,
                } => {
                    target_label = Some(chat_jid.clone());
                    self.check_write(&chat_jid)?;
                    self.check_chat_visible(&chat_jid).await?;
                    let out = self
                        .gateway
                        .delete_chat(&chat_jid, delete_media)
                        .await
                        .map_err(to_mcp_err)?;
                    json_ok(&out)
                }
                PendingSendAction::SendLocation {
                    recipient,
                    latitude,
                    longitude,
                    name,
                    address,
                } => {
                    target_label = Some(recipient.clone());
                    self.check_write(&recipient)?;
                    self.check_chat_visible(&recipient).await?;
                    let out = self
                        .dispatch_outbound(self.gateway.send_location(
                            &recipient,
                            latitude,
                            longitude,
                            name.as_deref(),
                            address.as_deref(),
                        ))
                        .await?;
                    json_ok(&out)
                }
                PendingSendAction::SendContact {
                    recipient,
                    display_name,
                    phone_number,
                    organization,
                } => {
                    target_label = Some(recipient.clone());
                    self.check_write(&recipient)?;
                    self.check_chat_visible(&recipient).await?;
                    let out = self
                        .dispatch_outbound(self.gateway.send_contact(
                            &recipient,
                            &display_name,
                            &phone_number,
                            organization.as_deref(),
                        ))
                        .await?;
                    json_ok(&out)
                }
            }
        }
        .await;
        self.record_outcome("confirm_send", start, target_label.as_deref(), true, res)
    }
}
