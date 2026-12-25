//! Two-step `--confirm-send` execution helpers decomposed by action category.

use rmcp::{ErrorData as McpError, model::CallToolResult};

use super::super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::security::PendingSendAction;
use crate::storage::sqlite::EnqueueScheduledMessage;

use PendingSendAction as A;

type ConfirmOutcome = Result<(Option<String>, CallToolResult), McpError>;

impl WhatsAppMcpServer {
    pub(super) async fn execute_pending_send(&self, action: PendingSendAction) -> ConfirmOutcome {
        match action {
            A::SendText {
                recipient: r,
                message: m,
                reply_to_message_id: q,
                mentions: mn,
                typing_seconds: t,
            } => self.confirm_send_text(r, m, q, mn, t).await,
            A::SendFile {
                recipient: r,
                media_path: p,
                caption: c,
                reply_to_message_id: q,
                as_document: d,
                view_once: v,
            } => self.confirm_send_file(r, p, c, q, d, v).await,
            A::SendAudio {
                recipient: r,
                media_path: p,
                reply_to_message_id: q,
                view_once: v,
            } => self.confirm_send_audio(r, p, q, v).await,
            A::SendSticker {
                recipient: r,
                media_path: p,
                audio_path: a,
                reply_to_message_id: q,
            } => self.confirm_send_sticker(r, p, a, q).await,
            A::ScheduleText {
                recipient: r,
                message: m,
                send_at: s,
                reply_to_message_id: q,
                mentions: mn,
            } => self.confirm_schedule_text(r, m, s, q, mn).await,
            A::ForwardMessage {
                source_chat_jid: s,
                message_id: i,
                target_recipient: t,
            } => self.confirm_forward(s, i, t).await,
            A::SendPoll {
                recipient: r,
                question: q,
                options: o,
                selectable_count: c,
            } => self.confirm_send_poll(r, q, o, c).await,
            A::DeleteMessage {
                chat_jid: c,
                message_id: i,
                admin_sender_jid: a,
            } => self.confirm_delete_msg(c, i, a).await,
            A::ClearChat {
                chat_jid: c,
                delete_starred: s,
                delete_media: m,
            } => self.confirm_clear_chat(c, s, m).await,
            A::DeleteChat {
                chat_jid: c,
                delete_media: m,
            } => self.confirm_delete_chat(c, m).await,
            A::SendLocation {
                recipient: r,
                latitude: la,
                longitude: lo,
                name: n,
                address: a,
            } => self.confirm_send_location(r, la, lo, n, a).await,
            A::SendContact {
                recipient: r,
                display_name: d,
                phone_number: p,
                organization: o,
            } => self.confirm_send_contact(r, d, p, o).await,
        }
    }

    async fn ensure_writable(&self, target: &str) -> Result<(), McpError> {
        self.check_write(target)?;
        self.check_chat_visible(target).await
    }

    async fn ensure_writable_media(
        &self,
        recipient: &str,
        media_path: &str,
        reply_to_message_id: Option<&str>,
    ) -> Result<String, McpError> {
        self.ensure_writable(recipient).await?;
        self.check_reply_quote(recipient, reply_to_message_id)
            .await?;
        Ok(self
            .security
            .check_send_file_allowed(media_path)
            .map_err(to_mcp_err)?
            .to_string_lossy()
            .to_string())
    }

    async fn confirm_send_text(
        &self,
        recipient: String,
        message: String,
        reply_to_message_id: Option<String>,
        mentions: Vec<String>,
        typing_seconds: u8,
    ) -> ConfirmOutcome {
        self.ensure_writable(&recipient).await?;
        self.check_reply_quote(&recipient, reply_to_message_id.as_deref())
            .await?;
        let out = self
            .dispatch_outbound_with_quote(
                &recipient,
                reply_to_message_id.as_deref(),
                self.gateway.send_text(
                    &recipient,
                    &message,
                    reply_to_message_id.as_deref(),
                    &mentions,
                    typing_seconds,
                ),
            )
            .await?;
        Ok((Some(recipient), json_ok(&out)?))
    }

    async fn confirm_send_file(
        &self,
        recipient: String,
        media_path: String,
        caption: Option<String>,
        reply_to: Option<String>,
        as_doc: bool,
        view_once: bool,
    ) -> ConfirmOutcome {
        let path = self
            .ensure_writable_media(&recipient, &media_path, reply_to.as_deref())
            .await?;
        let out = self
            .dispatch_outbound_with_quote(
                &recipient,
                reply_to.as_deref(),
                self.gateway.send_file_with_options(
                    &recipient,
                    &path,
                    caption.as_deref(),
                    reply_to.as_deref(),
                    as_doc,
                    view_once,
                ),
            )
            .await?;
        Ok((Some(recipient), json_ok(&out)?))
    }

    async fn confirm_send_audio(
        &self,
        recipient: String,
        media_path: String,
        reply_to: Option<String>,
        view_once: bool,
    ) -> ConfirmOutcome {
        let path = self
            .ensure_writable_media(&recipient, &media_path, reply_to.as_deref())
            .await?;
        let out = self
            .dispatch_outbound_with_quote(
                &recipient,
                reply_to.as_deref(),
                self.gateway.send_audio_with_options(
                    &recipient,
                    &path,
                    reply_to.as_deref(),
                    view_once,
                ),
            )
            .await?;
        Ok((Some(recipient), json_ok(&out)?))
    }

    async fn confirm_send_sticker(
        &self,
        recipient: String,
        media_path: String,
        audio_path: Option<String>,
        reply_to: Option<String>,
    ) -> ConfirmOutcome {
        let path = self
            .ensure_writable_media(&recipient, &media_path, reply_to.as_deref())
            .await?;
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
            .dispatch_outbound_with_quote(
                &recipient,
                reply_to.as_deref(),
                self.gateway.send_sticker(
                    &recipient,
                    &path,
                    canon_audio.as_deref(),
                    reply_to.as_deref(),
                ),
            )
            .await?;
        Ok((Some(recipient), json_ok(&out)?))
    }

    async fn confirm_schedule_text(
        &self,
        recipient: String,
        message: String,
        send_at: chrono::DateTime<chrono::Utc>,
        reply_to_message_id: Option<String>,
        mentions: Vec<String>,
    ) -> ConfirmOutcome {
        self.ensure_writable(&recipient).await?;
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
        Ok((Some(recipient), json_ok(&self.scrub_scheduled_record(row))?))
    }

    async fn confirm_forward(
        &self,
        source: String,
        msg_id: String,
        target: String,
    ) -> ConfirmOutcome {
        self.check_chat_read(&source)?;
        self.check_chat_visible(&source).await?;
        self.ensure_writable(&target).await?;
        let out = self
            .dispatch_outbound_forward(
                &source,
                &target,
                self.gateway.forward_message(&source, &msg_id, &target),
            )
            .await?;
        Ok((Some(target), json_ok(&out)?))
    }

    async fn confirm_send_poll(
        &self,
        recipient: String,
        question: String,
        options: Vec<String>,
        selectable_count: u32,
    ) -> ConfirmOutcome {
        self.ensure_writable(&recipient).await?;
        let out = self
            .dispatch_outbound(
                &recipient,
                self.gateway
                    .send_poll(&recipient, &question, &options, selectable_count),
            )
            .await?;
        Ok((Some(recipient), json_ok(&out)?))
    }

    async fn confirm_delete_msg(
        &self,
        chat_jid: String,
        message_id: String,
        admin_sender_jid: Option<String>,
    ) -> ConfirmOutcome {
        self.ensure_writable(&chat_jid).await?;
        let out = self
            .gateway
            .delete_message(&chat_jid, &message_id, admin_sender_jid.as_deref())
            .await
            .map_err(to_mcp_err)?;
        Ok((Some(chat_jid), json_ok(&out)?))
    }

    async fn confirm_clear_chat(
        &self,
        chat_jid: String,
        delete_starred: bool,
        delete_media: bool,
    ) -> ConfirmOutcome {
        self.ensure_writable(&chat_jid).await?;
        let out = self
            .gateway
            .clear_chat(&chat_jid, delete_starred, delete_media)
            .await
            .map_err(to_mcp_err)?;
        Ok((Some(chat_jid), json_ok(&out)?))
    }

    async fn confirm_delete_chat(&self, chat_jid: String, delete_media: bool) -> ConfirmOutcome {
        self.ensure_writable(&chat_jid).await?;
        let out = self
            .gateway
            .delete_chat(&chat_jid, delete_media)
            .await
            .map_err(to_mcp_err)?;
        Ok((Some(chat_jid), json_ok(&out)?))
    }

    async fn confirm_send_location(
        &self,
        recipient: String,
        latitude: f64,
        longitude: f64,
        name: Option<String>,
        address: Option<String>,
    ) -> ConfirmOutcome {
        self.ensure_writable(&recipient).await?;
        let out = self
            .dispatch_outbound(
                &recipient,
                self.gateway.send_location(
                    &recipient,
                    latitude,
                    longitude,
                    name.as_deref(),
                    address.as_deref(),
                ),
            )
            .await?;
        Ok((Some(recipient), json_ok(&out)?))
    }

    async fn confirm_send_contact(
        &self,
        recipient: String,
        display_name: String,
        phone_number: String,
        organization: Option<String>,
    ) -> ConfirmOutcome {
        self.ensure_writable(&recipient).await?;
        let out = self
            .dispatch_outbound(
                &recipient,
                self.gateway.send_contact(
                    &recipient,
                    &display_name,
                    &phone_number,
                    organization.as_deref(),
                ),
            )
            .await?;
        Ok((Some(recipient), json_ok(&out)?))
    }
}
