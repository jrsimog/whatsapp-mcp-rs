use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use tokio::process::Command;
use tokio::sync::watch;
use tracing::{error, info, warn};
use uuid::Uuid;
use whatsapp_rust::bot::{Bot, BotRunOutcome};
use whatsapp_rust::download::{DownloadLimits, DownloadParams};
use whatsapp_rust::features::{
    CatalogOptions, ClearChatOptions, CollectionOptions, EventCreationParams, EventRef,
    EventResponseType, MediaDeletion, MediaRetryResult, MediaReuploadRequest, PollRef,
    PollVoteCiphertext, PreviousDescription, ProfilePictureRequest, ProfilePictureTarget,
    StarredMessages, StatusPrivacySetting, StatusSendOptions,
};
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust::prelude::{
    Client, EditOptions, Event, EventKind, Jid, MessageBuilderExt, MessageExt, MessageId,
    MessageRef, MessageSecret, RunCompletionReason, SqliteStore, TokioRuntime,
};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::send::RevokeType;
use whatsapp_rust::transport::TokioWebSocketTransportFactory;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::iq::contacts::{ProfilePictureLookup, ProfilePictureType};
use whatsapp_rust::wacore::iq::groups::{
    GroupCreateOptions, GroupDescription, GroupParticipantOptions, GroupSubject, ParticipantType,
};
use whatsapp_rust::wacore::pair_code::PairCodeOptions;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::types::call::CallAction;
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::config::{AppConfig, QrMode};
use crate::domain::browser::{BrowserChoice, open_browser_window};
use crate::domain::chat_lock::{CHAT_LOCK_META_KEY, ChatLockHub, StoredSecretCode};
use crate::domain::jid::{extract_phone, normalize_recipient};
use crate::domain::media::{
    MediaCategory, UploadedMediaMeta, build_media_message, detect_media, download_filename,
    sanitize_filename,
};
use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, CallRecord, DownloadResult, GroupDetails,
    GroupInfo, GroupMembershipRequestInfo, GroupParticipantInfo, HealthResponse, LockedChatsStatus,
    MessageRecord, NewsletterSummary, PollOptionSummary, PollResults, ProfilePictureInfo,
    SendResult,
};
use crate::domain::pairing::PairingHub;
use crate::domain::protocol::{
    BackoffPolicy, DevicePlatform, ProtocolHealth, VersionSource, WaVersion,
};
use crate::domain::qr::{
    CLEAR_TERMINAL_AND_SCROLLBACK, format_connected_banner, render_compact_qr,
    style_ok_banner_for_tty, style_qr_for_tty,
};
use crate::domain::security::enforce_private_file;
use crate::domain::telemetry::UsageSummary;
use crate::error::{AppError, AppResult};
use crate::ports::gateway::WhatsAppGateway;
use crate::storage::sqlite::{
    ChatStatePatch, SqliteMessageStore, StoredEvent, StoredPoll, StoredPollVote, UpsertChat,
    UpsertContact, UpsertMessage,
};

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
}

/// Native `whatsapp-rust 0.8` adapter implementing `WhatsAppGateway` plus resilient background supervision.
pub struct NativeWhatsAppAdapter {
    config: AppConfig,
    store: SqliteMessageStore,
    health: ProtocolHealth,
    pairing: Arc<PairingHub>,
    chat_lock: Arc<ChatLockHub>,
    client_slot: Arc<RwLock<Option<Arc<Client>>>>,
}

impl NativeWhatsAppAdapter {
    pub fn new(
        config: AppConfig,
        store: SqliteMessageStore,
        pairing: Arc<PairingHub>,
    ) -> AppResult<Self> {
        let version_source = match config.wa_version.as_deref() {
            Some(raw) => {
                let _ = WaVersion::parse(raw)?;
                VersionSource::EnvOverride(raw.trim().to_string())
            }
            None => VersionSource::AutoSwJs,
        };

        Ok(Self {
            config,
            store,
            health: ProtocolHealth::new(version_source),
            pairing,
            chat_lock: Arc::new(ChatLockHub::new()),
            client_slot: Arc::new(RwLock::new(None)),
        })
    }

    pub fn chat_lock(&self) -> Arc<ChatLockHub> {
        self.chat_lock.clone()
    }

    pub fn health_tracker(&self) -> &ProtocolHealth {
        &self.health
    }

    /// Runs the native `whatsapp-rust` bot in a supervised loop until shutdown or terminal state.
    pub async fn run_supervisor(&self, mut shutdown_rx: watch::Receiver<bool>) -> AppResult<()> {
        let backoff = BackoffPolicy::default();
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            match self.run_single_session(&mut shutdown_rx).await {
                Ok(true) => break,
                Ok(false) => {
                    attempt = 0;
                }
                Err(err) => {
                    self.health.mark_reconnecting(err.to_string());
                    warn!("whatsapp supervisor session ended with error: {err}");
                }
            }

            let status = self.health.snapshot().status;
            if !backoff.should_reconnect(status) {
                error!(
                    status = ?status,
                    hint = ?self.health.snapshot().remediation_hint,
                    "stopping reconnect loop due to terminal protocol status"
                );
                break;
            }

            let delay = backoff.delay_for(attempt);
            attempt = attempt.saturating_add(1);
            info!(
                attempt,
                delay_secs = delay.as_secs(),
                "scheduling whatsapp reconnect"
            );

            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }

        if let Some(client) = self.take_client() {
            let _ = client.shutdown().await;
        }
        Ok(())
    }

    async fn run_single_session(&self, shutdown_rx: &mut watch::Receiver<bool>) -> AppResult<bool> {
        crate::domain::security::enforce_private_dir(&self.config.store_dir)?;
        let session_path = self.config.session_db_path();
        let session_path_str = session_path
            .to_str()
            .ok_or_else(|| AppError::Validation("invalid UTF-8 session db path".to_string()))?;

        let backend = SqliteStore::open(session_path_str)
            .await
            .map_err(|e| AppError::Storage(format!("failed opening session store: {e}")))?;
        let _ = enforce_private_file(&session_path);
        match self.store.sync_lid_mappings_from_session_db(&session_path) {
            Ok(n) if n > 0 => info!(count = n, "synchronized LID mappings from session.db"),
            Err(err) => warn!("failed initial LID sync from session.db: {err}"),
            _ => {}
        }

        let platform = DevicePlatform::parse(&self.config.device_platform)?;
        let device_props = DevicePropsOverride::new()
            .with_os(self.config.device_name.clone())
            .with_platform_type(platform.to_wa_platform_type());

        let mut builder = Bot::builder()
            .with_backend(backend)
            .with_transport_factory(TokioWebSocketTransportFactory::new())
            .with_http_client(UreqHttpClient::new())
            .with_runtime(TokioRuntime)
            .with_device_props(device_props);

        if let Some(raw_version) = self.config.wa_version.as_deref() {
            let parsed = WaVersion::parse(raw_version)?;
            builder = builder.with_version(parsed.as_tuple());
            info!(version = %raw_version, "using pinned WA_VERSION override");
        }

        if let Some(ref phone) = self.config.pair_phone {
            let digits: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.len() < 7 {
                return Err(AppError::Validation(format!(
                    "invalid --pair-phone value '{phone}'"
                )));
            }
            let opts = PairCodeOptions {
                phone_number: digits,
                ..Default::default()
            };
            builder = builder.with_pair_code(opts);
        }

        let event_ctx = Arc::new(ProtocolEventContext {
            health: self.health.clone(),
            store: self.store.clone(),
            pairing: self.pairing.clone(),
            qr_mode: self.config.qr_mode,
            browser: self.config.browser,
            browser_bin: self.config.browser_bin.clone(),
            browser_base_url: self.config.local_browser_base_url(),
            session_db_path: self.config.session_db_path(),
            qr_visible: AtomicBool::new(false),
        });
        let watched_kinds = &[
            EventKind::Connected,
            EventKind::Disconnected,
            EventKind::ClientOutdated,
            EventKind::LoggedOut,
            EventKind::TemporaryBan,
            EventKind::StreamReplaced,
            EventKind::ConnectFailure,
            EventKind::PairingQrCode,
            EventKind::PairingQrCodesExhausted,
            EventKind::PairingCode,
            EventKind::PairSuccess,
            EventKind::Messages,
            EventKind::HistorySync,
            EventKind::Receipt,
            EventKind::MarkChatAsReadUpdate,
            EventKind::ArchiveUpdate,
            EventKind::PinUpdate,
            EventKind::MuteUpdate,
            EventKind::LockChatUpdate,
            EventKind::StarUpdate,
            EventKind::DeleteChatUpdate,
            EventKind::ClearChatUpdate,
            EventKind::DeleteMessageForMeUpdate,
            EventKind::IncomingCall,
            EventKind::MissedCall,
            EventKind::CallEndedElsewhere,
            EventKind::ContactUpdated,
            EventKind::ContactUpdate,
            EventKind::GroupUpdate,
        ];

        builder = builder.on_event_for(watched_kinds, move |event, _client| {
            let ctx = event_ctx.clone();
            async move {
                handle_protocol_event(&event, &ctx).await;
            }
        });

        let bot = builder
            .build()
            .await
            .map_err(|e| AppError::Protocol(format!("failed building whatsapp bot: {e}")))?;

        let client = bot.client();
        self.set_client(Some(client.clone()));
        let mut handle = bot.spawn();

        let should_stop = tokio::select! {
            outcome = &mut handle => {
                match outcome {
                    BotRunOutcome::Completed(RunCompletionReason::ShutdownRequested) => true,
                    BotRunOutcome::Completed(RunCompletionReason::AutoReconnectDisabled { protocol_error, .. }) => {
                        warn!(?protocol_error, "whatsapp auto-reconnect disabled");
                        false
                    }
                    BotRunOutcome::Completed(other) => {
                        warn!(?other, "whatsapp run completed unexpectedly");
                        false
                    }
                    BotRunOutcome::AbortRequested => true,
                    BotRunOutcome::Unobserved => false,
                    _ => false,
                }
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    let _ = client.shutdown().await;
                    let _ = handle.shutdown().await;
                    true
                } else {
                    false
                }
            }
        };

        self.set_client(None);
        Ok(should_stop)
    }

    fn set_client(&self, client: Option<Arc<Client>>) {
        *self.client_slot.write().expect("client slot lock poisoned") = client;
    }

    fn take_client(&self) -> Option<Arc<Client>> {
        self.client_slot
            .write()
            .expect("client slot lock poisoned")
            .take()
    }

    fn active_client(&self) -> AppResult<Arc<Client>> {
        self.client_slot
            .read()
            .expect("client slot lock poisoned")
            .clone()
            .ok_or_else(|| {
                AppError::Gateway("WhatsApp client is not connected right now".to_string())
            })
    }

    fn parse_jid(&self, recipient: &str) -> AppResult<(String, Jid)> {
        let normalized = normalize_recipient(recipient)?;
        let jid = Jid::from_str(&normalized).map_err(|e| {
            AppError::Validation(format!("invalid WhatsApp JID '{normalized}': {e}"))
        })?;
        Ok((normalized, jid))
    }

    fn resolve_status_recipients(&self, recipients: &[String]) -> AppResult<Vec<Jid>> {
        if !recipients.is_empty() {
            let mut out = Vec::with_capacity(recipients.len());
            for raw in recipients {
                out.push(self.parse_jid(raw)?.1);
            }
            return Ok(out);
        }
        let chats = self.store.list_chats(
            None,
            200,
            0,
            false,
            crate::domain::models::ChatSortBy::LastActive,
            false,
        )?;
        let mut out = Vec::new();
        for c in chats {
            if !c.is_group
                && c.jid.ends_with("@s.whatsapp.net")
                && let Ok(j) = Jid::from_str(&c.jid)
            {
                out.push(j);
            }
        }
        if out.is_empty() {
            return Err(AppError::Validation(
                "no status recipients found; pass explicit `recipients` phone numbers or JIDs"
                    .to_string(),
            ));
        }
        Ok(out)
    }

    fn own_sender_label(&self) -> String {
        self.health
            .snapshot()
            .connected_jid
            .unwrap_or_else(|| "me".to_string())
    }

    async fn convert_to_ogg_opus(&self, input_path: &Path) -> AppResult<PathBuf> {
        let tmp_root = ensure_private_tmp_dir(&self.config.store_dir)?;
        let tmp_path = tmp_root.join(format!("wa_voice_{}.ogg", Uuid::new_v4()));

        let output = match Command::new("ffmpeg")
            .arg("-y")
            .arg("-i")
            .arg(input_path)
            .arg("-c:a")
            .arg("libopus")
            .arg("-b:a")
            .arg("32k")
            .arg("-ac")
            .arg("1")
            .arg(&tmp_path)
            .output()
            .await
        {
            Ok(out) => out,
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp_path).await;
                return Err(AppError::Gateway(format!(
                    "failed invoking ffmpeg for voice conversion (is ffmpeg installed?): {e}"
                )));
            }
        };

        if !output.status.success() {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::Gateway(format!(
                "ffmpeg failed converting audio to Ogg Opus: {stderr}"
            )));
        }

        let _ = enforce_private_file(&tmp_path);
        Ok(tmp_path)
    }

    async fn try_recover_and_download(
        &self,
        client: &Client,
        record: &MessageRecord,
        norm_chat: &str,
        media_type: MediaType,
        target_path: &Path,
    ) -> AppResult<()> {
        let media_key = record
            .media_key
            .as_deref()
            .ok_or_else(|| AppError::NotFound("stored message is missing media_key".to_string()))?;
        let file_sha256 = record.file_sha256.as_deref().ok_or_else(|| {
            AppError::NotFound("stored message is missing file_sha256".to_string())
        })?;
        let key_arr: &[u8; 32] = media_key
            .try_into()
            .map_err(|_| AppError::Gateway("stored media_key is not 32 bytes".to_string()))?;

        let chat_jid = Jid::from_str(norm_chat)
            .map_err(|e| AppError::Validation(format!("invalid chat JID '{norm_chat}': {e}")))?;
        let msg_id = MessageId::new(&record.id)
            .map_err(|e| AppError::Validation(format!("invalid message id: {e}")))?;

        let sender_jid = if record.is_from_me {
            None
        } else {
            Jid::from_str(&record.sender).ok()
        };

        let msg_ref = MessageRef::new(&chat_jid, msg_id, sender_jid.as_ref(), record.is_from_me)
            .map_err(|e| AppError::Gateway(format!("cannot construct reupload MessageRef: {e}")))?;

        let retry = client
            .media_reupload()
            .request(&MediaReuploadRequest {
                target: msg_ref,
                media_key: key_arr,
            })
            .await
            .map_err(|e| AppError::Gateway(format!("media reupload request failed: {e}")))?;

        let new_direct_path = match retry {
            MediaRetryResult::Success { direct_path, .. } => direct_path,
            other => {
                return Err(AppError::Gateway(format!(
                    "media reupload did not succeed: {other:?}"
                )));
            }
        };

        let params = DownloadParams::reupload(
            new_direct_path,
            media_key,
            file_sha256,
            record.file_length.unwrap_or(0),
            media_type,
        )
        .map_err(|e| AppError::Gateway(format!("invalid reupload download params: {e}")))?;

        let file = std::fs::File::create(target_path)?;
        let _file = client
            .download_to_writer(&params, file, DownloadLimits::default())
            .await
            .map_err(|e| AppError::Gateway(format!("failed downloading reuploaded media: {e}")))?;

        Ok(())
    }
}

#[async_trait]
impl WhatsAppGateway for NativeWhatsAppAdapter {
    async fn health(&self) -> AppResult<HealthResponse> {
        Ok(HealthResponse {
            protocol: self.health.snapshot(),
            store: self.store.stats()?,
        })
    }

    async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
        self.store.usage_stats(window_hours, &self.config.store_dir)
    }

    async fn send_text(
        &self,
        recipient: &str,
        message: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        typing_seconds: u8,
    ) -> AppResult<SendResult> {
        if message.trim().is_empty() {
            return Err(AppError::Validation(
                "message text must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_jid(recipient)?;
        let reply_id = reply_to_message_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut normalized_mentions = Vec::with_capacity(mentions.len());
        for m in mentions {
            normalized_mentions.push(normalize_recipient(m)?);
        }

        if typing_seconds > 0 {
            let secs = typing_seconds.min(10);
            let _ = client.chatstate().send_composing(&jid).await;
            tokio::time::sleep(std::time::Duration::from_secs(u64::from(secs))).await;
            let _ = client.chatstate().send_paused(&jid).await;
        }

        let res = if reply_id.is_some() || !normalized_mentions.is_empty() {
            let mut ctx = wa::ContextInfo::default();
            if let Some(ref quoted_id) = reply_id {
                ctx.stanza_id = Some(quoted_id.clone());
                if let Ok(Some(quoted)) =
                    self.store.get_message_by_id_and_chat(quoted_id, &norm_jid)
                    && !quoted.is_from_me
                {
                    ctx.participant = Some(quoted.sender);
                }
            }
            if !normalized_mentions.is_empty() {
                ctx.mentioned_jid = normalized_mentions;
            }
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some(message.to_string());
            ext.context_info = MessageField::some(ctx);
            let mut proto_msg = wa::Message::default();
            proto_msg.extended_text_message = MessageField::some(ext);

            client
                .send_message(jid, proto_msg)
                .await
                .map_err(|e| AppError::Gateway(format!("failed sending text: {e}")))?
        } else {
            client
                .send_text(jid, message)
                .await
                .map_err(|e| AppError::Gateway(format!("failed sending text: {e}")))?
        };

        let msg_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: message.to_string(),
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: reply_id,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Message sent to {recipient}"),
        })
    }

    async fn send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_jid(recipient)?;
        let path = Path::new(media_path);
        let bytes = tokio::fs::read(path).await.map_err(|e| {
            AppError::NotFound(format!("failed reading media file '{media_path}': {e}"))
        })?;

        let header_len = bytes.len().min(32);
        let media_info = detect_media(path, &bytes[..header_len]);
        let upload = client
            .upload(
                bytes,
                media_info.category.to_wa_media_type(),
                Default::default(),
            )
            .await
            .map_err(|e| {
                AppError::Gateway(format!("failed uploading media '{media_path}': {e}"))
            })?;

        let meta = meta_from_upload(&upload);
        let proto_msg = build_media_message(&media_info, caption, meta.clone(), false);
        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending media message: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: caption.unwrap_or("").to_string(),
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some(media_info.category.as_str().to_string()),
            filename: Some(media_info.file_name.clone()),
            mime_type: Some(media_info.mime_type.clone()),
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: Some(meta.direct_path),
            media_url: Some(meta.url),
            media_key: Some(meta.media_key),
            file_sha256: Some(meta.file_sha256),
            file_enc_sha256: Some(meta.file_enc_sha256),
            file_length: Some(meta.file_length),
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!(
                "{} sent to {recipient} ({})",
                media_info.file_name, media_info.mime_type
            ),
        })
    }

    async fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_jid(recipient)?;
        let src_path = Path::new(media_path);
        if !src_path.exists() {
            return Err(AppError::NotFound(format!(
                "audio file '{media_path}' does not exist"
            )));
        }

        let ext = src_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());

        let (upload_path, cleanup_tmp) = if matches!(ext.as_deref(), Some("ogg" | "opus")) {
            (src_path.to_path_buf(), None)
        } else {
            let converted = self.convert_to_ogg_opus(src_path).await?;
            (converted.clone(), Some(converted))
        };

        let read_res = tokio::fs::read(&upload_path).await;
        if let Some(tmp) = cleanup_tmp {
            let _ = tokio::fs::remove_file(tmp).await;
        }
        let bytes = read_res?;

        let media_info = crate::domain::media::MediaInfo {
            category: MediaCategory::Audio,
            mime_type: "audio/ogg; codecs=opus".to_string(),
            file_name: sanitize_filename(
                src_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("voice.ogg"),
            ),
        };

        let upload = client
            .upload(bytes, MediaType::Audio, Default::default())
            .await
            .map_err(|e| AppError::Gateway(format!("failed uploading audio: {e}")))?;

        let meta = meta_from_upload(&upload);
        let proto_msg = build_media_message(&media_info, None, meta.clone(), true);
        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending voice note: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: String::new(),
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("audio".to_string()),
            filename: Some(media_info.file_name),
            mime_type: Some(media_info.mime_type),
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: Some(meta.direct_path),
            media_url: Some(meta.url),
            media_key: Some(meta.media_key),
            file_sha256: Some(meta.file_sha256),
            file_enc_sha256: Some(meta.file_enc_sha256),
            file_length: Some(meta.file_length),
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Audio voice note sent to {recipient}"),
        })
    }

    async fn send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult> {
        let q = question.trim();
        if q.is_empty() {
            return Err(AppError::Validation(
                "poll question must not be empty".to_string(),
            ));
        }
        let clean_options: Vec<String> = options
            .iter()
            .map(|o| o.trim().to_string())
            .filter(|o| !o.is_empty())
            .collect();
        if clean_options.len() < 2 || clean_options.len() > 12 {
            return Err(AppError::Validation(
                "poll options must contain between 2 and 12 non-empty choices".to_string(),
            ));
        }
        let count = selectable_count.clamp(1, clean_options.len() as u32);
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_jid(recipient)?;

        let created = client
            .polls()
            .create(jid, q, &clean_options, count)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending poll: {e}")))?;

        let msg_id = created.send_result().message_id.to_string();
        let _ = self.store.upsert_poll(&StoredPoll {
            message_id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            creator_jid: created.creator().to_string(),
            question: q.to_string(),
            options: clean_options.clone(),
            message_secret: created.secret().as_bytes().to_vec(),
            selectable_count: count,
            timestamp: Utc::now(),
        });
        let summary = format!("[Encuesta] {q} ({})", clean_options.join(" | "));
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: summary,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("poll".to_string()),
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
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Poll sent to {recipient}"),
        })
    }

    async fn send_location(
        &self,
        recipient: &str,
        latitude: f64,
        longitude: f64,
        name: Option<&str>,
        address: Option<&str>,
    ) -> AppResult<SendResult> {
        if !latitude.is_finite() || !(-90.0..=90.0).contains(&latitude) {
            return Err(AppError::Validation(
                "latitude must be a finite number between -90 and 90".to_string(),
            ));
        }
        if !longitude.is_finite() || !(-180.0..=180.0).contains(&longitude) {
            return Err(AppError::Validation(
                "longitude must be a finite number between -180 and 180".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_jid(recipient)?;

        let mut loc = wa::message::LocationMessage::default();
        loc.degrees_latitude = Some(latitude);
        loc.degrees_longitude = Some(longitude);
        loc.name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        loc.address = address
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let summary = format_location(&loc);
        let mut proto_msg = wa::Message::default();
        proto_msg.location_message = MessageField::some(loc);

        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending location: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: summary,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("location".to_string()),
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
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Location sent to {recipient}"),
        })
    }

    async fn send_contact(
        &self,
        recipient: &str,
        display_name: &str,
        phone_number: &str,
        organization: Option<&str>,
    ) -> AppResult<SendResult> {
        let clean_name = display_name.trim().replace(['\r', '\n'], " ");
        if clean_name.is_empty() {
            return Err(AppError::Validation(
                "contact display_name must not be empty".to_string(),
            ));
        }
        let clean_phone = phone_number.trim().replace(['\r', '\n'], "");
        let digits: String = clean_phone.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() < 7 {
            return Err(AppError::Validation(format!(
                "invalid contact phone_number '{phone_number}'"
            )));
        }
        let formatted_phone = if clean_phone.starts_with('+') {
            clean_phone.clone()
        } else {
            format!("+{digits}")
        };

        let esc_name = escape_vcard_value(&clean_name);
        let mut vcard = format!("BEGIN:VCARD\nVERSION:3.0\nN:;{esc_name};;;\nFN:{esc_name}\n");
        if let Some(org) = organization
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| escape_vcard_value(&s.replace(['\r', '\n'], " ")))
        {
            vcard.push_str(&format!("ORG:{org};\n"));
        }
        vcard.push_str(&format!(
            "TEL;type=CELL;type=VOICE;waid={digits}:{formatted_phone}\nEND:VCARD"
        ));

        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_jid(recipient)?;

        let mut contact_msg = wa::message::ContactMessage::default();
        contact_msg.display_name = Some(clean_name.clone());
        contact_msg.vcard = Some(vcard);

        let summary = format_contact_card(&contact_msg);
        let mut proto_msg = wa::Message::default();
        proto_msg.contact_message = MessageField::some(contact_msg);

        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending contact card: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
            id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: summary,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: Some("contact".to_string()),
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
        })?;
        let _ = self.store.clear_chat_unread(&norm_jid);

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Contact '{clean_name}' sent to {recipient}"),
        })
    }

    async fn download_media(
        &self,
        message_id: &str,
        chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult> {
        let client = self.active_client()?;
        let norm_chat = normalize_recipient(chat_jid)?;
        let record = self
            .store
            .get_message_by_id_and_chat(message_id, &norm_chat)?
            .ok_or_else(|| {
                AppError::NotFound(format!(
                    "message '{message_id}' in chat '{norm_chat}' not found"
                ))
            })?;

        let media_type_str = record.media_type.as_deref().ok_or_else(|| {
            AppError::Validation(format!(
                "message '{message_id}' contains no downloadable media"
            ))
        })?;

        let media_type = match media_type_str {
            "image" => MediaType::Image,
            "video" => MediaType::Video,
            "audio" => MediaType::Audio,
            "sticker" => MediaType::Sticker,
            _ => MediaType::Document,
        };

        let direct_path = record.direct_path.as_deref().ok_or_else(|| {
            AppError::NotFound("stored message is missing CDN direct_path".to_string())
        })?;
        let media_key = record
            .media_key
            .as_deref()
            .ok_or_else(|| AppError::NotFound("stored message is missing media_key".to_string()))?;
        let file_sha256 = record.file_sha256.as_deref().ok_or_else(|| {
            AppError::NotFound("stored message is missing file_sha256".to_string())
        })?;
        let file_enc_sha256 = record.file_enc_sha256.as_deref().ok_or_else(|| {
            AppError::NotFound("stored message is missing file_enc_sha256".to_string())
        })?;
        let file_length = record.file_length.unwrap_or(0);

        let params = DownloadParams::encrypted(
            direct_path,
            media_key,
            file_sha256,
            file_enc_sha256,
            file_length,
            media_type,
        )
        .map_err(|e| AppError::Gateway(format!("invalid stored download params: {e}")))?;

        let safe_chat = sanitize_filename(&norm_chat.replace('@', "_"));
        let safe_id = sanitize_filename(message_id);
        let safe_file = download_filename(
            record.filename.as_deref(),
            record.mime_type.as_deref(),
            media_type_str,
        );
        let target_dir = self.config.media_dir().join(safe_chat);
        crate::domain::security::enforce_private_dir(&target_dir)?;
        let target_path = target_dir.join(format!("{safe_id}_{safe_file}"));

        let file = std::fs::File::create(&target_path)?;
        let initial_dl = client
            .download_to_writer(&params, file, DownloadLimits::default())
            .await;

        let mut recovered = false;
        if let Err(initial_err) = initial_dl {
            warn!(%initial_err, "direct CDN download failed; trying media reupload");
            if let Err(reup_err) = self
                .try_recover_and_download(&client, &record, &norm_chat, media_type, &target_path)
                .await
            {
                let _ = std::fs::remove_file(&target_path);
                return Err(AppError::Gateway(format!(
                    "download failed ({initial_err}); media reupload also failed ({reup_err})"
                )));
            }
            recovered = true;
        }
        let _ = enforce_private_file(&target_path);

        let mut transcript = None;
        let mut extra_note = if recovered {
            " (recovered via media reupload)"
        } else {
            ""
        }
        .to_string();

        if transcribe && media_type_str == "audio" {
            match transcribe_audio_local(&self.config.store_dir, &target_path).await {
                Some(txt) => transcript = Some(txt),
                None => extra_note.push_str("; whisper CLI not installed, transcription skipped"),
            }
        }

        let path_str = target_path.to_string_lossy().to_string();
        Ok(DownloadResult {
            success: true,
            message: format!("Downloaded {media_type_str} media{extra_note}"),
            file_path: Some(path_str),
            mime_type: record.mime_type,
            transcript,
        })
    }

    async fn react_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        emoji: &str,
        sender_jid: Option<&str>,
        from_me: bool,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm_chat, chat) = self.parse_jid(chat_jid)?;

        let mut key = wa::MessageKey::default();
        key.remote_jid = Some(norm_chat.clone());
        key.id = Some(message_id.trim().to_string());
        key.from_me = Some(from_me);

        let participant = match sender_jid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(normalize_recipient(s)?),
            None => self
                .store
                .get_message_by_id_and_chat(message_id, &norm_chat)?
                .filter(|m| !m.is_from_me)
                .map(|m| m.sender),
        };
        if !from_me && participant.is_some() {
            key.participant = participant;
        }

        let res = client
            .send_reaction_raw(chat, key, emoji.trim())
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending reaction: {e}")))?;

        self.store.upsert_reaction(
            &norm_chat,
            message_id,
            &self.own_sender_label(),
            emoji,
            Utc::now(),
        )?;

        Ok(ActionResult {
            success: true,
            message: if emoji.trim().is_empty() {
                "Reaction removed".to_string()
            } else {
                format!("Reacted with {}", emoji.trim())
            },
            id: Some(res.message_id.to_string()),
        })
    }

    async fn edit_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_text: &str,
    ) -> AppResult<ActionResult> {
        if new_text.trim().is_empty() {
            return Err(AppError::Validation(
                "new_text must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_chat, chat) = self.parse_jid(chat_jid)?;

        let res = client
            .edit_message_raw(
                chat,
                message_id.trim(),
                wa::Message::text(new_text),
                EditOptions::default(),
            )
            .await
            .map_err(|e| AppError::Gateway(format!("failed editing message: {e}")))?;

        self.store
            .apply_message_edit(&norm_chat, message_id, new_text)?;

        Ok(ActionResult {
            success: true,
            message: format!("Edited message {message_id}"),
            id: Some(res.message_id.to_string()),
        })
    }

    async fn delete_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm_chat, chat) = self.parse_jid(chat_jid)?;

        let revoke_type = match admin_sender_jid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw_sender) => {
                let (_, sender_jid) = self.parse_jid(raw_sender)?;
                RevokeType::Admin {
                    original_sender: sender_jid,
                }
            }
            None => RevokeType::Sender,
        };

        let res = client
            .revoke_message_raw(chat, message_id.trim(), revoke_type)
            .await
            .map_err(|e| AppError::Gateway(format!("failed revoking message: {e}")))?;

        self.store.mark_message_deleted(&norm_chat, message_id)?;

        Ok(ActionResult {
            success: true,
            message: format!("Revoked message {message_id}"),
            id: Some(res.message_id.to_string()),
        })
    }

    async fn forward_message(
        &self,
        source_chat_jid: &str,
        message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let norm_src = normalize_recipient(source_chat_jid)?;
        let (norm_target, target_jid) = self.parse_jid(target_recipient)?;

        let record = self
            .store
            .get_message_by_id_and_chat(message_id, &norm_src)?
            .ok_or_else(|| {
                AppError::NotFound(format!(
                    "source message '{message_id}' in chat '{norm_src}' not found"
                ))
            })?;

        let proto_msg = build_forward_protobuf(&record)?;
        let res = client
            .send_message(target_jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed forwarding message: {e}")))?;

        let new_id = res.message_id.to_string();
        self.store.upsert_message(&UpsertMessage {
            id: new_id.clone(),
            chat_jid: norm_target.clone(),
            chat_name: None,
            sender: self.own_sender_label(),
            content: record.content,
            timestamp: Utc::now(),
            is_from_me: true,
            media_type: record.media_type,
            filename: record.filename,
            mime_type: record.mime_type,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: true,
            direct_path: record.direct_path,
            media_url: record.media_url,
            media_key: record.media_key,
            file_sha256: record.file_sha256,
            file_enc_sha256: record.file_enc_sha256,
            file_length: record.file_length,
        })?;
        let _ = self.store.clear_chat_unread(&norm_target);

        Ok(SendResult {
            success: true,
            message_id: Some(new_id),
            recipient: norm_target,
            message: format!("Forwarded message {message_id} to {target_recipient}"),
        })
    }

    async fn mark_read(
        &self,
        chat_jid: &str,
        message_ids: &[String],
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        if message_ids.is_empty() {
            return Err(AppError::Validation(
                "message_ids must contain at least one ID".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (_, chat) = self.parse_jid(chat_jid)?;
        let sender = match sender_jid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(self.parse_jid(s)?.1),
            None => None,
        };
        let refs: Vec<&str> = message_ids.iter().map(String::as_str).collect();

        client
            .mark_as_read(&chat, sender.as_ref(), &refs)
            .await
            .map_err(|e| AppError::Gateway(format!("failed marking messages as read: {e}")))?;

        let _ = self.store.clear_chat_unread(chat_jid);

        Ok(ActionResult {
            success: true,
            message: format!("Marked {} message(s) as read", message_ids.len()),
            id: None,
        })
    }

    async fn fetch_history(&self, chat_jid: &str, count: u32) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm_chat, chat) = self.parse_jid(chat_jid)?;
        let oldest = self
            .store
            .get_oldest_message_in_chat(&norm_chat)?
            .ok_or_else(|| {
                AppError::NotFound(format!(
                    "no stored anchor message found for chat '{norm_chat}'"
                ))
            })?;

        let anchor_chat = Jid::from_str(&oldest.chat_jid).unwrap_or(chat);
        let req_id = client
            .fetch_message_history(
                &anchor_chat,
                &oldest.id,
                oldest.is_from_me,
                oldest.timestamp.timestamp_millis(),
                count.clamp(1, 100) as i32,
            )
            .await
            .map_err(|e| AppError::Gateway(format!("failed requesting history sync: {e}")))?;

        Ok(ActionResult {
            success: true,
            message: format!(
                "Requested {} older messages for {norm_chat} before {}",
                count.clamp(1, 100),
                oldest.id
            ),
            id: Some(req_id),
        })
    }

    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
        let client = self.active_client()?;
        let groups =
            client.groups().list_participating().await.map_err(|e| {
                AppError::Gateway(format!("failed listing participating groups: {e}"))
            })?;

        let mut out = Vec::with_capacity(groups.len());
        for g in groups {
            let jid = g.id.to_string();
            let _ = self.store.upsert_chat(UpsertChat {
                jid: &jid,
                name: g.subject.as_deref(),
                last_message_time: None,
            });
            out.push(GroupInfo {
                jid,
                subject: g.subject,
                participant_count: g.participant_count,
            });
        }
        Ok(out)
    }

    async fn locked_chats_status(&self) -> AppResult<LockedChatsStatus> {
        let expires = self.chat_lock.remaining_seconds();
        Ok(LockedChatsStatus {
            unlocked: expires.is_some(),
            expires_in_seconds: expires,
            unlock_url: None,
            message: None,
        })
    }

    async fn request_locked_chats_unlock(
        &self,
        ttl_secs: u64,
        wait_seconds: u64,
        open_browser: bool,
    ) -> AppResult<LockedChatsStatus> {
        if let Some(remaining) = self.chat_lock.remaining_seconds() {
            return Ok(LockedChatsStatus {
                unlocked: true,
                expires_in_seconds: Some(remaining),
                unlock_url: None,
                message: Some("Locked chats are already unlocked.".to_string()),
            });
        }

        let token = self.chat_lock.begin_browser_unlock(ttl_secs);
        let url = format!(
            "{}/unlock?token={token}",
            self.config.local_browser_base_url().trim_end_matches('/')
        );

        let browser_note = if open_browser {
            match open_browser_window(
                &url,
                420,
                420,
                self.config.browser,
                self.config.browser_bin.as_deref(),
            ) {
                Ok(launched) => {
                    info!(browser = %launched, "opened secure locked-chat unlock window");
                    format!("Opened unlock window in {launched}.")
                }
                Err(err) => {
                    warn!("failed opening unlock browser window ({err})");
                    format!("Could not open browser automatically ({err}); open the URL manually.")
                }
            }
        } else {
            "Open the unlock URL in your browser or run `whatsapp-mcp-rs unlock` in your terminal."
                .to_string()
        };

        if wait_seconds > 0 && self.chat_lock.wait_for_unlock(wait_seconds).await {
            return Ok(LockedChatsStatus {
                unlocked: true,
                expires_in_seconds: self.chat_lock.remaining_seconds(),
                unlock_url: None,
                message: Some("Locked chats unlocked successfully.".to_string()),
            });
        }

        Ok(LockedChatsStatus {
            unlocked: self.chat_lock.is_unlocked(),
            expires_in_seconds: self.chat_lock.remaining_seconds(),
            unlock_url: if self.chat_lock.is_unlocked() {
                None
            } else {
                Some(url)
            },
            message: Some(browser_note),
        })
    }

    async fn lock_chats_session(&self) -> AppResult<ActionResult> {
        self.chat_lock.lock();
        Ok(ActionResult {
            success: true,
            message: "Locked chats session closed; hidden chats are invisible again.".to_string(),
            id: None,
        })
    }

    // --- Block 2A: Chat & Message Organization ---

    async fn archive_chat(&self, chat_jid: &str, archived: bool) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(chat_jid)?;
        if archived {
            client
                .chat_actions()
                .archive_chat(&jid, None)
                .await
                .map_err(|e| AppError::Gateway(format!("failed archiving chat: {e}")))?;
        } else {
            client
                .chat_actions()
                .unarchive_chat(&jid, None)
                .await
                .map_err(|e| AppError::Gateway(format!("failed unarchiving chat: {e}")))?;
        }
        let _ = self.store.set_chat_archived(&norm, archived);
        Ok(ActionResult {
            success: true,
            message: if archived {
                format!("Archived chat {norm}")
            } else {
                format!("Unarchived chat {norm}")
            },
            id: Some(norm),
        })
    }

    async fn pin_chat(&self, chat_jid: &str, pinned: bool) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(chat_jid)?;
        if pinned {
            client
                .chat_actions()
                .pin_chat(&jid)
                .await
                .map_err(|e| AppError::Gateway(format!("failed pinning chat: {e}")))?;
        } else {
            client
                .chat_actions()
                .unpin_chat(&jid)
                .await
                .map_err(|e| AppError::Gateway(format!("failed unpinning chat: {e}")))?;
        }
        let _ = self.store.set_chat_pinned(&norm, pinned);
        Ok(ActionResult {
            success: true,
            message: if pinned {
                format!("Pinned chat {norm}")
            } else {
                format!("Unpinned chat {norm}")
            },
            id: Some(norm),
        })
    }

    async fn mute_chat(
        &self,
        chat_jid: &str,
        muted: bool,
        duration_seconds: Option<u64>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(chat_jid)?;
        let stored_until = if muted {
            if let Some(secs) = duration_seconds.filter(|&s| s > 0) {
                let until_secs = Utc::now().timestamp().saturating_add(secs as i64);
                let until_ms = until_secs.saturating_mul(1000);
                client
                    .chat_actions()
                    .mute_chat_until(&jid, until_ms)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed muting chat: {e}")))?;
                Some(until_secs)
            } else {
                client
                    .chat_actions()
                    .mute_chat(&jid)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed muting chat: {e}")))?;
                Some(i64::MAX)
            }
        } else {
            client
                .chat_actions()
                .unmute_chat(&jid)
                .await
                .map_err(|e| AppError::Gateway(format!("failed unmuting chat: {e}")))?;
            None
        };
        let _ = self.store.set_chat_muted(&norm, stored_until);
        Ok(ActionResult {
            success: true,
            message: if muted {
                format!("Muted chat {norm}")
            } else {
                format!("Unmuted chat {norm}")
            },
            id: Some(norm),
        })
    }

    async fn lock_chat(&self, chat_jid: &str, locked: bool) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(chat_jid)?;
        if locked {
            client
                .chat_actions()
                .lock_chat(&jid)
                .await
                .map_err(|e| AppError::Gateway(format!("failed locking chat: {e}")))?;
        } else {
            client
                .chat_actions()
                .unlock_chat(&jid)
                .await
                .map_err(|e| AppError::Gateway(format!("failed unlocking chat: {e}")))?;
        }
        let _ = self.store.set_chat_locked(&norm, locked);
        Ok(ActionResult {
            success: true,
            message: if locked {
                format!("Locked chat {norm}")
            } else {
                format!("Unlocked chat {norm}")
            },
            id: Some(norm),
        })
    }

    async fn star_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        from_me: bool,
        sender_jid: Option<&str>,
        starred: bool,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, chat) = self.parse_jid(chat_jid)?;
        let msg_id = MessageId::new(message_id.trim())
            .map_err(|e| AppError::Validation(format!("invalid message_id: {e}")))?;
        let sender_parsed = match sender_jid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(self.parse_jid(s)?.1),
            None => None,
        };
        let target = MessageRef::new(&chat, msg_id, sender_parsed.as_ref(), from_me)
            .map_err(|e| AppError::Validation(format!("invalid message reference: {e}")))?;
        if starred {
            client
                .chat_actions()
                .star_message(&target)
                .await
                .map_err(|e| AppError::Gateway(format!("failed starring message: {e}")))?;
        } else {
            client
                .chat_actions()
                .unstar_message(&target)
                .await
                .map_err(|e| AppError::Gateway(format!("failed unstarring message: {e}")))?;
        }
        let _ = self.store.set_message_starred(&norm, message_id, starred);
        Ok(ActionResult {
            success: true,
            message: if starred {
                format!("Starred message {message_id}")
            } else {
                format!("Unstarred message {message_id}")
            },
            id: Some(message_id.to_string()),
        })
    }

    async fn mark_chat_as_read(&self, chat_jid: &str, read: bool) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(chat_jid)?;
        client
            .chat_actions()
            .mark_chat_as_read(&jid, read, None)
            .await
            .map_err(|e| AppError::Gateway(format!("failed updating chat read state: {e}")))?;
        if read {
            let _ = self.store.clear_chat_unread(&norm);
        } else {
            let _ = self.store.set_chat_marked_as_unread(&norm, true);
        }
        Ok(ActionResult {
            success: true,
            message: if read {
                format!("Marked chat {norm} as read")
            } else {
                format!("Marked chat {norm} as unread")
            },
            id: Some(norm),
        })
    }

    async fn delete_message_for_me(
        &self,
        chat_jid: &str,
        message_id: &str,
        from_me: bool,
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, chat) = self.parse_jid(chat_jid)?;
        let msg_id = MessageId::new(message_id.trim())
            .map_err(|e| AppError::Validation(format!("invalid message_id: {e}")))?;
        let sender_parsed = match sender_jid.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) => Some(self.parse_jid(s)?.1),
            None => None,
        };
        let target = MessageRef::new(&chat, msg_id, sender_parsed.as_ref(), from_me)
            .map_err(|e| AppError::Validation(format!("invalid message reference: {e}")))?;
        let ts = self
            .store
            .get_message_by_id_and_chat(message_id, &norm)?
            .map(|m| m.timestamp.timestamp());
        client
            .chat_actions()
            .delete_message_for_me(&target, true, ts)
            .await
            .map_err(|e| AppError::Gateway(format!("failed deleting message for me: {e}")))?;
        let _ = self.store.delete_message_local(&norm, message_id);
        Ok(ActionResult {
            success: true,
            message: format!("Deleted message {message_id} for me"),
            id: Some(message_id.to_string()),
        })
    }

    async fn clear_chat(
        &self,
        chat_jid: &str,
        delete_starred: bool,
        delete_media: bool,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(chat_jid)?;
        let opts = ClearChatOptions::default()
            .with_starred_messages(if delete_starred {
                StarredMessages::Delete
            } else {
                StarredMessages::Keep
            })
            .with_media(if delete_media {
                MediaDeletion::Delete
            } else {
                MediaDeletion::Keep
            });
        client
            .chat_actions()
            .clear_chat_with_options(&jid, opts, None)
            .await
            .map_err(|e| AppError::Gateway(format!("failed clearing chat: {e}")))?;
        let _ = self.store.clear_chat_local(&norm, delete_starred);
        Ok(ActionResult {
            success: true,
            message: format!("Cleared messages in chat {norm}"),
            id: Some(norm),
        })
    }

    async fn delete_chat(&self, chat_jid: &str, delete_media: bool) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(chat_jid)?;
        client
            .chat_actions()
            .delete_chat(&jid, delete_media, None)
            .await
            .map_err(|e| AppError::Gateway(format!("failed deleting chat: {e}")))?;
        let _ = self.store.delete_chat_local(&norm);
        Ok(ActionResult {
            success: true,
            message: format!("Deleted chat {norm}"),
            id: Some(norm),
        })
    }

    // --- Block 2B: Statuses ---

    async fn post_status_text(
        &self,
        text: &str,
        background_argb: Option<u32>,
        recipients: &[String],
    ) -> AppResult<SendResult> {
        let body = text.trim();
        if body.is_empty() {
            return Err(AppError::Validation(
                "status text must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let parsed_recipients = self.resolve_status_recipients(recipients)?;
        let opts = StatusSendOptions::default().with_privacy(if recipients.is_empty() {
            StatusPrivacySetting::Contacts
        } else {
            StatusPrivacySetting::AllowList
        });
        let sent = client
            .status()
            .send_text(
                body,
                background_argb.unwrap_or(0xFF0B1220),
                wa::message::extended_text_message::FontType::SYSTEM,
                &parsed_recipients,
                opts,
            )
            .await
            .map_err(|e| AppError::Gateway(format!("failed posting text status: {e}")))?;
        let msg_id = sent.message_id.to_string();
        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: "status@broadcast".to_string(),
            message: "Posted text status update".to_string(),
        })
    }

    async fn post_status_media(
        &self,
        media_path: &str,
        caption: Option<&str>,
        recipients: &[String],
    ) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let path = PathBuf::from(media_path);
        let bytes = tokio::fs::read(&path).await.map_err(|e| {
            AppError::Validation(format!("failed reading '{}': {e}", path.display()))
        })?;
        let info = detect_media(&path, &bytes);
        let parsed_recipients = self.resolve_status_recipients(recipients)?;
        let opts = StatusSendOptions::default().with_privacy(if recipients.is_empty() {
            StatusPrivacySetting::Contacts
        } else {
            StatusPrivacySetting::AllowList
        });

        let sent = match info.category {
            MediaCategory::Image => {
                let upload = client
                    .upload(bytes, MediaType::Image, Default::default())
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed uploading status image: {e}"))
                    })?;
                client
                    .status()
                    .send_image(upload, Vec::new(), caption, &parsed_recipients, opts)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed posting image status: {e}")))?
            }
            MediaCategory::Video => {
                let upload = client
                    .upload(bytes, MediaType::Video, Default::default())
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed uploading status video: {e}"))
                    })?;
                client
                    .status()
                    .send_video(upload, Vec::new(), 0, caption, &parsed_recipients, opts)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed posting video status: {e}")))?
            }
            other => {
                return Err(AppError::Validation(format!(
                    "status media must be image or video (got {:?})",
                    other
                )));
            }
        };

        Ok(SendResult {
            success: true,
            message_id: Some(sent.message_id.to_string()),
            recipient: "status@broadcast".to_string(),
            message: "Posted media status update".to_string(),
        })
    }

    async fn revoke_status(
        &self,
        message_id: &str,
        recipients: &[String],
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let msg_id = MessageId::new(message_id.trim())
            .map_err(|e| AppError::Validation(format!("invalid message_id: {e}")))?;
        let parsed_recipients = self.resolve_status_recipients(recipients)?;
        let opts = StatusSendOptions::default().with_privacy(if recipients.is_empty() {
            StatusPrivacySetting::Contacts
        } else {
            StatusPrivacySetting::AllowList
        });
        client
            .status()
            .revoke(msg_id, &parsed_recipients, opts)
            .await
            .map_err(|e| AppError::Gateway(format!("failed revoking status: {e}")))?;
        let _ = self
            .store
            .mark_message_deleted("status@broadcast", message_id);
        Ok(ActionResult {
            success: true,
            message: format!("Revoked status {message_id}"),
            id: Some(message_id.to_string()),
        })
    }

    // --- Block 2C: Polls & Events ---

    async fn vote_poll(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
        selected_options: &[String],
    ) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let (norm, chat) = self.parse_jid(chat_jid)?;
        let stored = self
            .store
            .get_poll(&norm, poll_message_id)?
            .ok_or_else(|| {
                AppError::NotFound(format!(
                    "poll '{poll_message_id}' not found in local store (message_secret required to vote)"
                ))
            })?;
        let creator = Jid::from_str(&stored.creator_jid)
            .map_err(|e| AppError::Validation(format!("invalid stored poll creator JID: {e}")))?;
        let secret = MessageSecret::try_from(stored.message_secret.as_slice())
            .map_err(|e| AppError::Protocol(format!("invalid stored poll message_secret: {e}")))?;
        let msg_id = MessageId::new(&stored.message_id)
            .map_err(|e| AppError::Validation(format!("invalid poll message_id: {e}")))?;
        let from_me = creator.to_string() == self.own_sender_label();
        let msg_ref = MessageRef::new(
            &chat,
            msg_id,
            if from_me { None } else { Some(&creator) },
            from_me,
        )
        .map_err(|e| AppError::Protocol(format!("failed constructing poll message ref: {e}")))?;
        let poll_ref = PollRef::new(msg_ref, &creator, &secret)
            .map_err(|e| AppError::Protocol(format!("failed constructing poll ref: {e}")))?;
        let sent = client
            .polls()
            .vote(&poll_ref, selected_options)
            .await
            .map_err(|e| AppError::Gateway(format!("failed voting in poll: {e}")))?;
        Ok(SendResult {
            success: true,
            message_id: Some(sent.message_id.to_string()),
            recipient: norm,
            message: format!("Voted in poll {poll_message_id}"),
        })
    }

    async fn get_poll_results(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
    ) -> AppResult<PollResults> {
        let client = self.active_client()?;
        let (norm, _) = self.parse_jid(chat_jid)?;
        let stored = self
            .store
            .get_poll(&norm, poll_message_id)?
            .ok_or_else(|| {
                AppError::NotFound(format!("poll '{poll_message_id}' not found in local store"))
            })?;
        let creator = Jid::from_str(&stored.creator_jid)
            .map_err(|e| AppError::Validation(format!("invalid stored poll creator JID: {e}")))?;
        let raw_votes = self.store.list_poll_votes(&norm, poll_message_id)?;
        let parsed_votes: Vec<(Jid, StoredPollVote)> = raw_votes
            .into_iter()
            .filter_map(|v| Jid::from_str(&v.voter_jid).ok().map(|j| (j, v)))
            .collect();
        let vote_refs: Vec<(&Jid, PollVoteCiphertext<'_>)> = parsed_votes
            .iter()
            .map(|(j, v)| {
                (
                    j,
                    PollVoteCiphertext {
                        enc_payload: &v.enc_payload,
                        enc_iv: &v.enc_iv,
                    },
                )
            })
            .collect();

        let aggregated = client
            .polls()
            .aggregate_votes(
                &stored.options,
                &vote_refs,
                &stored.message_secret,
                &stored.message_id,
                &creator,
            )
            .await
            .map_err(|e| AppError::Gateway(format!("failed aggregating poll votes: {e}")))?;

        let total_votes = parsed_votes.len();
        let options = aggregated
            .into_iter()
            .map(|o| PollOptionSummary {
                vote_count: o.voters.len(),
                name: o.name,
                voters: o.voters,
            })
            .collect();

        Ok(PollResults {
            message_id: stored.message_id,
            chat_jid: norm,
            question: stored.question,
            options,
            total_votes,
        })
    }

    async fn create_event(
        &self,
        chat_jid: &str,
        name: &str,
        description: Option<&str>,
        start_time: Option<i64>,
        end_time: Option<i64>,
        join_link: Option<&str>,
        extra_guests_allowed: Option<bool>,
    ) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(chat_jid)?;
        let params = EventCreationParams::builder()
            .name(name.trim().to_string())
            .maybe_description(description.map(str::to_string))
            .maybe_start_time(start_time)
            .maybe_end_time(end_time)
            .maybe_join_link(join_link.map(str::to_string))
            .maybe_extra_guests_allowed(extra_guests_allowed)
            .build();
        let created = client
            .events()
            .create(jid, params)
            .await
            .map_err(|e| AppError::Gateway(format!("failed creating event: {e}")))?;
        let msg_id = created.send_result().message_id.to_string();
        let _ = self.store.upsert_event(&StoredEvent {
            message_id: msg_id.clone(),
            chat_jid: norm.clone(),
            creator_jid: created.creator().to_string(),
            name: name.trim().to_string(),
            message_secret: created.secret().as_bytes().to_vec(),
            timestamp: Utc::now(),
        });
        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm,
            message: format!("Created event '{}'", name.trim()),
        })
    }

    async fn respond_event(
        &self,
        chat_jid: &str,
        event_message_id: &str,
        response: &str,
        extra_guest_count: Option<i32>,
    ) -> AppResult<SendResult> {
        let client = self.active_client()?;
        let (norm, chat) = self.parse_jid(chat_jid)?;
        let rsvp = match response.trim().to_ascii_lowercase().as_str() {
            "going" | "yes" | "asistire" => EventResponseType::GOING,
            "not_going" | "no" | "decline" => EventResponseType::NOT_GOING,
            "maybe" | "tal_vez" => EventResponseType::MAYBE,
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported event response '{other}': expected going, not_going, or maybe"
                )));
            }
        };
        let stored = self
            .store
            .get_event(&norm, event_message_id)?
            .ok_or_else(|| {
                AppError::NotFound(format!(
                    "event '{event_message_id}' not found in local store (message_secret required)"
                ))
            })?;
        let creator = Jid::from_str(&stored.creator_jid)
            .map_err(|e| AppError::Validation(format!("invalid event creator JID: {e}")))?;
        let secret = MessageSecret::try_from(stored.message_secret.as_slice())
            .map_err(|e| AppError::Protocol(format!("invalid event message_secret: {e}")))?;
        let msg_id = MessageId::new(&stored.message_id)
            .map_err(|e| AppError::Validation(format!("invalid event message_id: {e}")))?;
        let from_me = creator.to_string() == self.own_sender_label();
        let msg_ref = MessageRef::new(
            &chat,
            msg_id,
            if from_me { None } else { Some(&creator) },
            from_me,
        )
        .map_err(|e| AppError::Protocol(format!("failed constructing event message ref: {e}")))?;
        let ev_ref = EventRef::new(msg_ref, &creator, &secret)
            .map_err(|e| AppError::Protocol(format!("failed constructing event ref: {e}")))?;
        let sent = client
            .events()
            .respond(&ev_ref, rsvp, extra_guest_count)
            .await
            .map_err(|e| AppError::Gateway(format!("failed responding to event: {e}")))?;
        Ok(SendResult {
            success: true,
            message_id: Some(sent.message_id.to_string()),
            recipient: norm,
            message: format!("Responded '{response}' to event {event_message_id}"),
        })
    }

    // --- Block 3: Groups ---

    async fn get_group_info(&self, group_jid: &str) -> AppResult<GroupDetails> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let meta = client
            .groups()
            .fetch_metadata(&jid)
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching group metadata: {e}")))?;
        let participants: Vec<GroupParticipantInfo> = meta
            .participants
            .into_iter()
            .map(|p| GroupParticipantInfo {
                jid: p.jid.to_string(),
                phone_number: p.phone_number.map(|n| n.to_string()),
                is_admin: matches!(
                    p.participant_type,
                    ParticipantType::Admin | ParticipantType::SuperAdmin
                ),
                is_super_admin: matches!(p.participant_type, ParticipantType::SuperAdmin),
            })
            .collect();
        Ok(GroupDetails {
            jid: norm,
            subject: meta.subject.unwrap_or_default(),
            description: meta.description,
            participant_count: participants.len(),
            participants,
            is_locked: meta.is_locked,
            is_announce: meta.is_announcement,
            ephemeral_expiration: meta.ephemeral.and_then(|e| e.expiration).unwrap_or(0),
        })
    }

    async fn create_group(
        &self,
        subject: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let mut opts_parts = Vec::with_capacity(participants.len());
        for raw in participants {
            let (_, jid) = self.parse_jid(raw)?;
            opts_parts.push(GroupParticipantOptions::new(jid));
        }
        let options = GroupCreateOptions::builder()
            .subject(subject.trim())
            .participants(opts_parts)
            .build();
        let created = client
            .groups()
            .create_group(options)
            .await
            .map_err(|e| AppError::Gateway(format!("failed creating group: {e}")))?;
        let gid = created.metadata.id.to_string();
        let _ = self.store.upsert_chat(UpsertChat {
            jid: &gid,
            name: Some(subject.trim()),
            last_message_time: Some(Utc::now()),
        });
        Ok(ActionResult {
            success: true,
            message: format!("Created group '{}' ({gid})", subject.trim()),
            id: Some(gid),
        })
    }

    async fn update_group_subject(
        &self,
        group_jid: &str,
        subject: &str,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let subj = GroupSubject::new(subject.trim())
            .map_err(|e| AppError::Validation(format!("invalid group subject: {e}")))?;
        client
            .groups()
            .set_subject(jid, subj)
            .await
            .map_err(|e| AppError::Gateway(format!("failed updating group subject: {e}")))?;
        let _ = self.store.upsert_chat(UpsertChat {
            jid: &norm,
            name: Some(subject.trim()),
            last_message_time: None,
        });
        Ok(ActionResult {
            success: true,
            message: format!("Updated subject for group {norm}"),
            id: Some(norm),
        })
    }

    async fn update_group_description(
        &self,
        group_jid: &str,
        description: Option<&str>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let desc = match description.map(str::trim).filter(|s| !s.is_empty()) {
            Some(d) => Some(
                GroupDescription::new(d)
                    .map_err(|e| AppError::Validation(format!("invalid group description: {e}")))?,
            ),
            None => None,
        };
        client
            .groups()
            .set_description(jid, desc, PreviousDescription::Resolve)
            .await
            .map_err(|e| AppError::Gateway(format!("failed updating group description: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: format!("Updated description for group {norm}"),
            id: Some(norm),
        })
    }

    async fn manage_group_participants(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        if participants.is_empty() {
            return Err(AppError::Validation(
                "participants must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        let mut parsed = Vec::with_capacity(participants.len());
        for raw in participants {
            parsed.push(self.parse_jid(raw)?.1);
        }
        match action.trim().to_ascii_lowercase().as_str() {
            "add" => {
                client
                    .groups()
                    .add_participants(jid, &parsed)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed adding participants: {e}")))?;
            }
            "remove" => {
                client
                    .groups()
                    .remove_participants(jid, &parsed)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed removing participants: {e}")))?;
            }
            "promote" => {
                client
                    .groups()
                    .promote_participants(jid, &parsed)
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed promoting participants: {e}"))
                    })?;
            }
            "demote" => {
                client
                    .groups()
                    .demote_participants(jid, &parsed)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed demoting participants: {e}")))?;
            }
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported group participant action '{other}': expected add, remove, promote, or demote"
                )));
            }
        }
        Ok(ActionResult {
            success: true,
            message: format!(
                "Executed '{action}' for {} participant(s) in {norm}",
                parsed.len()
            ),
            id: Some(norm),
        })
    }

    async fn get_group_invite_link(&self, group_jid: &str, reset: bool) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (_, jid) = self.parse_jid(group_jid)?;
        let link = client
            .groups()
            .get_invite_link(jid, reset)
            .await
            .map_err(|e| AppError::Gateway(format!("failed getting invite link: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: link.clone(),
            id: Some(link),
        })
    }

    async fn get_group_membership_requests(
        &self,
        group_jid: &str,
    ) -> AppResult<Vec<GroupMembershipRequestInfo>> {
        let client = self.active_client()?;
        let (_, jid) = self.parse_jid(group_jid)?;
        let reqs = client
            .groups()
            .get_membership_requests(jid)
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching membership requests: {e}")))?;
        Ok(reqs
            .into_iter()
            .map(|r| GroupMembershipRequestInfo {
                jid: r.jid.to_string(),
                timestamp: r
                    .request_time
                    .and_then(|s| ts_to_opt(s as i64))
                    .unwrap_or_else(Utc::now),
            })
            .collect())
    }

    async fn leave_group(&self, group_jid: &str) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(group_jid)?;
        client
            .groups()
            .leave(jid)
            .await
            .map_err(|e| AppError::Gateway(format!("failed leaving group: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: format!("Left group {norm}"),
            id: Some(norm),
        })
    }

    // --- Block 3: Contacts, Blocking, Profile, Newsletters ---

    async fn save_contact(
        &self,
        jid: &str,
        full_name: Option<&str>,
        first_name: Option<&str>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, parsed) = self.parse_jid(jid)?;
        client
            .chat_actions()
            .save_contact(
                &parsed,
                full_name.map(str::to_string),
                first_name.map(str::to_string),
                true,
            )
            .await
            .map_err(|e| AppError::Gateway(format!("failed saving contact: {e}")))?;
        let _ = self.store.upsert_contact(UpsertContact {
            jid: &norm,
            phone: &extract_phone(&norm),
            push_name: first_name,
            full_name,
        });
        Ok(ActionResult {
            success: true,
            message: format!("Saved contact {norm}"),
            id: Some(norm),
        })
    }

    async fn remove_contact(&self, jid: &str) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, parsed) = self.parse_jid(jid)?;
        client
            .chat_actions()
            .remove_contact(&parsed)
            .await
            .map_err(|e| AppError::Gateway(format!("failed removing contact: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: format!("Removed contact {norm}"),
            id: Some(norm),
        })
    }

    async fn list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> {
        let client = self.active_client()?;
        let entries = client
            .blocking()
            .get_blocklist()
            .await
            .map_err(|e| AppError::Gateway(format!("failed getting blocklist: {e}")))?;
        Ok(entries
            .into_iter()
            .map(|e| BlockedContactInfo {
                jid: e.jid.to_string(),
            })
            .collect())
    }

    async fn set_contact_blocked(&self, jid: &str, blocked: bool) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, parsed) = self.parse_jid(jid)?;
        if blocked {
            client
                .blocking()
                .block(&parsed)
                .await
                .map_err(|e| AppError::Gateway(format!("failed blocking contact: {e}")))?;
        } else {
            client
                .blocking()
                .unblock(&parsed)
                .await
                .map_err(|e| AppError::Gateway(format!("failed unblocking contact: {e}")))?;
        }
        Ok(ActionResult {
            success: true,
            message: if blocked {
                format!("Blocked contact {norm}")
            } else {
                format!("Unblocked contact {norm}")
            },
            id: Some(norm),
        })
    }

    async fn get_profile_picture(
        &self,
        jid: &str,
        full_resolution: bool,
    ) -> AppResult<ProfilePictureInfo> {
        let client = self.active_client()?;
        let (norm, parsed) = self.parse_jid(jid)?;
        let target = if norm.ends_with("@g.us") {
            ProfilePictureTarget::Group(&parsed)
        } else {
            ProfilePictureTarget::Contact(&parsed)
        };
        let pic_type = if full_resolution {
            ProfilePictureType::Full
        } else {
            ProfilePictureType::Preview
        };
        let req = ProfilePictureRequest::new(target, pic_type);
        match client
            .pictures()
            .lookup(req)
            .await
            .map_err(|e| AppError::Gateway(format!("failed looking up profile picture: {e}")))?
        {
            ProfilePictureLookup::Found(pic) => Ok(ProfilePictureInfo {
                jid: norm,
                has_picture: true,
                url: Some(pic.url),
                id: Some(pic.id),
            }),
            _ => Ok(ProfilePictureInfo {
                jid: norm,
                has_picture: false,
                url: None,
                id: None,
            }),
        }
    }

    async fn update_profile(
        &self,
        push_name: Option<&str>,
        status_text: Option<&str>,
    ) -> AppResult<ActionResult> {
        if push_name.is_none() && status_text.is_none() {
            return Err(AppError::Validation(
                "provide at least push_name or status_text".to_string(),
            ));
        }
        let client = self.active_client()?;
        if let Some(name) = push_name.map(str::trim).filter(|s| !s.is_empty()) {
            let _ = client
                .profile()
                .set_push_name(name)
                .await
                .map_err(|e| AppError::Gateway(format!("failed updating push name: {e}")))?;
        }
        if let Some(status) = status_text {
            client
                .profile()
                .set_status_text(status.trim())
                .await
                .map_err(|e| AppError::Gateway(format!("failed updating profile status: {e}")))?;
        }
        Ok(ActionResult {
            success: true,
            message: "Updated WhatsApp profile".to_string(),
            id: None,
        })
    }

    async fn list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> {
        let client = self.active_client()?;
        let list = client
            .newsletter()
            .list_subscribed()
            .await
            .map_err(|e| AppError::Gateway(format!("failed listing newsletters: {e}")))?;
        Ok(list
            .into_iter()
            .map(|n| NewsletterSummary {
                jid: n.jid.to_string(),
                name: n.name,
                description: n.description,
                subscriber_count: Some(n.subscriber_count),
                invite_code: n.invite_code,
                muted: n.muted.unwrap_or(false),
            })
            .collect())
    }

    async fn manage_newsletter(
        &self,
        newsletter_jid: &str,
        action: &str,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let (norm, parsed) = self.parse_jid(newsletter_jid)?;
        match action.trim().to_ascii_lowercase().as_str() {
            "join" | "follow" => {
                client
                    .newsletter()
                    .join(&parsed)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed joining newsletter: {e}")))?;
            }
            "leave" | "unfollow" => {
                client
                    .newsletter()
                    .leave(&parsed)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed leaving newsletter: {e}")))?;
            }
            "mute" => {
                client
                    .newsletter()
                    .set_follower_mute(&parsed, true)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed muting newsletter: {e}")))?;
            }
            "unmute" => {
                client
                    .newsletter()
                    .set_follower_mute(&parsed, false)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed unmuting newsletter: {e}")))?;
            }
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported newsletter action '{other}': expected join, leave, mute, or unmute"
                )));
            }
        }
        Ok(ActionResult {
            success: true,
            message: format!("Executed '{action}' on newsletter {norm}"),
            id: Some(norm),
        })
    }

    // --- Block 3: Business ---

    async fn get_business_catalog(
        &self,
        jid: &str,
        limit: u32,
        after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        let client = self.active_client()?;
        let (norm, parsed) = self.parse_jid(jid)?;
        let mut opts = CatalogOptions::default();
        opts.limit = limit.clamp(1, 50);
        opts.after = after.map(str::to_string);
        opts.image_width = 300;
        opts.image_height = 300;
        opts.allow_shop_source = true;
        let cat = client
            .business()
            .get_catalog(&parsed, &opts)
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching business catalog: {e}")))?;
        let products: Vec<serde_json::Value> = cat
            .products
            .into_iter()
            .map(|p| {
                serde_json::json!({
                    "id": p.id,
                    "retailer_id": p.retailer_id,
                    "name": p.name,
                    "description": p.description,
                    "url": p.url,
                })
            })
            .collect();
        Ok(BusinessPayload {
            jid: norm,
            kind: "catalog".to_string(),
            data: serde_json::json!({
                "products": products,
                "after_cursor": cat.after_cursor,
            }),
        })
    }

    async fn get_business_collections(
        &self,
        jid: &str,
        limit: u32,
        after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        let client = self.active_client()?;
        let (norm, parsed) = self.parse_jid(jid)?;
        let mut opts = CollectionOptions::default();
        opts.collection_limit = limit.clamp(1, 25);
        opts.item_limit = 10;
        opts.after = after.map(str::to_string);
        opts.image_width = 300;
        opts.image_height = 300;
        let cols = client
            .business()
            .get_collections(&parsed, &opts)
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching business collections: {e}")))?;
        let items: Vec<serde_json::Value> = cols
            .collections
            .into_iter()
            .map(|c| {
                serde_json::json!({
                    "id": c.id,
                    "name": c.name,
                    "product_count": c.products.len(),
                })
            })
            .collect();
        Ok(BusinessPayload {
            jid: norm,
            kind: "collections".to_string(),
            data: serde_json::json!({
                "collections": items,
                "after_cursor": cols.after_cursor,
            }),
        })
    }

    async fn get_business_order(
        &self,
        jid: &str,
        order_id: &str,
        token: &str,
    ) -> AppResult<BusinessPayload> {
        let client = self.active_client()?;
        let (norm, parsed) = self.parse_jid(jid)?;
        let order = client
            .business()
            .get_order(&parsed, order_id.trim(), token.trim())
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching business order: {e}")))?;
        let products: Vec<serde_json::Value> = order
            .products
            .into_iter()
            .map(|p| {
                serde_json::json!({
                    "id": p.id,
                    "name": p.name,
                    "quantity": p.quantity,
                })
            })
            .collect();
        Ok(BusinessPayload {
            jid: norm,
            kind: "order".to_string(),
            data: serde_json::json!({
                "order_id": order_id,
                "creation_timestamp": order.creation_timestamp,
                "products": products,
            }),
        })
    }
}

fn build_forward_protobuf(record: &MessageRecord) -> AppResult<wa::Message> {
    let mut ctx = wa::ContextInfo::default();
    ctx.is_forwarded = Some(true);
    ctx.forwarding_score = Some(1);

    let mut msg = wa::Message::default();
    if let Some(ref media_type) = record.media_type
        && let (Some(url), Some(dp), Some(mk), Some(sha), Some(enc_sha)) = (
            record.media_url.as_ref(),
            record.direct_path.as_ref(),
            record.media_key.as_ref(),
            record.file_sha256.as_ref(),
            record.file_enc_sha256.as_ref(),
        )
    {
        let mime = record
            .mime_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_string());
        let caption = (!record.content.is_empty()).then(|| record.content.clone());
        match media_type.as_str() {
            "image" => {
                let mut img = wa::message::ImageMessage::default();
                img.url = Some(url.clone());
                img.direct_path = Some(dp.clone());
                img.media_key = Some(mk.clone());
                img.file_sha256 = Some(sha.clone());
                img.file_enc_sha256 = Some(enc_sha.clone());
                img.file_length = record.file_length;
                img.mimetype = Some(mime);
                img.caption = caption;
                img.context_info = MessageField::some(ctx);
                msg.image_message = MessageField::some(img);
                return Ok(msg);
            }
            "video" => {
                let mut vid = wa::message::VideoMessage::default();
                vid.url = Some(url.clone());
                vid.direct_path = Some(dp.clone());
                vid.media_key = Some(mk.clone());
                vid.file_sha256 = Some(sha.clone());
                vid.file_enc_sha256 = Some(enc_sha.clone());
                vid.file_length = record.file_length;
                vid.mimetype = Some(mime);
                vid.caption = caption;
                vid.context_info = MessageField::some(ctx);
                msg.video_message = MessageField::some(vid);
                return Ok(msg);
            }
            "audio" => {
                let mut aud = wa::message::AudioMessage::default();
                aud.url = Some(url.clone());
                aud.direct_path = Some(dp.clone());
                aud.media_key = Some(mk.clone());
                aud.file_sha256 = Some(sha.clone());
                aud.file_enc_sha256 = Some(enc_sha.clone());
                aud.file_length = record.file_length;
                aud.mimetype = Some(mime);
                aud.context_info = MessageField::some(ctx);
                msg.audio_message = MessageField::some(aud);
                return Ok(msg);
            }
            _ => {
                let fname = record
                    .filename
                    .clone()
                    .unwrap_or_else(|| "file".to_string());
                let mut doc = wa::message::DocumentMessage::default();
                doc.url = Some(url.clone());
                doc.direct_path = Some(dp.clone());
                doc.media_key = Some(mk.clone());
                doc.file_sha256 = Some(sha.clone());
                doc.file_enc_sha256 = Some(enc_sha.clone());
                doc.file_length = record.file_length;
                doc.mimetype = Some(mime);
                doc.file_name = Some(fname.clone());
                doc.title = Some(fname);
                doc.caption = caption;
                doc.context_info = MessageField::some(ctx);
                msg.document_message = MessageField::some(doc);
                return Ok(msg);
            }
        }
    }

    if record.content.trim().is_empty() {
        return Err(AppError::Validation(
            "source message has neither text nor forwardable CDN media".to_string(),
        ));
    }
    let mut ext = wa::message::ExtendedTextMessage::default();
    ext.text = Some(record.content.clone());
    ext.context_info = MessageField::some(ctx);
    msg.extended_text_message = MessageField::some(ext);
    Ok(msg)
}

fn ensure_private_tmp_dir(store_dir: &Path) -> AppResult<PathBuf> {
    let tmp_root = store_dir.join(".tmp");
    crate::domain::security::enforce_private_dir(&tmp_root)?;
    Ok(tmp_root)
}

async fn transcribe_audio_local(store_dir: &Path, audio_path: &Path) -> Option<String> {
    let tmp_root = ensure_private_tmp_dir(store_dir).ok()?;
    let out_dir = tmp_root.join(format!("whisper_{}", Uuid::new_v4()));
    if crate::domain::security::enforce_private_dir(&out_dir).is_err() {
        return None;
    }

    let text = async {
        let output = Command::new("whisper")
            .arg(audio_path)
            .args(["--model", "base", "--output_format", "txt", "--output_dir"])
            .arg(&out_dir)
            .output()
            .await
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let stem = audio_path.file_stem()?.to_string_lossy().to_string();
        let txt_path = out_dir.join(format!("{stem}.txt"));
        tokio::fs::read_to_string(&txt_path)
            .await
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }
    .await;

    let _ = std::fs::remove_dir_all(&out_dir);
    text
}

struct ProtocolEventContext {
    health: ProtocolHealth,
    store: SqliteMessageStore,
    pairing: Arc<PairingHub>,
    qr_mode: QrMode,
    browser: BrowserChoice,
    browser_bin: Option<PathBuf>,
    browser_base_url: String,
    session_db_path: PathBuf,
    qr_visible: AtomicBool,
}

async fn handle_protocol_event(event: &Event, ctx: &ProtocolEventContext) {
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
            let current_jid = health
                .snapshot()
                .connected_jid
                .or_else(|| SqliteMessageStore::read_own_pn_from_session_db(session_db_path));
            let _ = store.sync_lid_mappings_from_session_db(session_db_path);
            pairing.mark_connected(current_jid.clone());
            if qr_visible.swap(false, Ordering::SeqCst) {
                clear_qr_and_print_banner(current_jid.as_deref());
            }
            health.mark_connected(current_jid, fallback);
        }
        Event::PairSuccess(pair) => {
            let jid_str = pair.id.to_string();
            let lid_str = pair.lid.to_string();
            if lid_str.ends_with("@lid") && jid_str.ends_with("@s.whatsapp.net") {
                let _ = store.upsert_lid_mapping(&lid_str, &jid_str);
            }
            info!(jid = %jid_str, "device pairing succeeded");
            pairing.mark_connected(Some(jid_str.clone()));
            if qr_visible.swap(false, Ordering::SeqCst) {
                clear_qr_and_print_banner(Some(&jid_str));
            }
            health.mark_connected(Some(jid_str), false);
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
            health.mark_reconnecting(format!("{:?}", disc.reason));
        }
        Event::ClientOutdated(_) => {
            health.mark_client_outdated("server rejected client version as outdated");
        }
        Event::LoggedOut(lo) => {
            health.mark_logged_out(format!(
                "reason={:?}, on_connect={}",
                lo.reason, lo.on_connect
            ));
        }
        Event::TemporaryBan(ban) => {
            health.mark_temporary_ban(format!(
                "{}, expires in {}s",
                ban.code,
                ban.expire.as_secs()
            ));
        }
        Event::StreamReplaced(_) => {
            health.mark_error(
                "stream_replaced",
                "another client stream replaced this session",
            );
        }
        Event::ConnectFailure(cf) => {
            if cf.reason.is_logged_out() {
                health.mark_logged_out(format!("{:?}", cf.reason));
            } else {
                health.mark_reconnecting(format!("connect failure: {:?}", cf.reason));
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
                    let _ = store.upsert_call(&CallRecord {
                        call_id: call_id.clone(),
                        caller_jid: call_creator.to_string(),
                        caller_name: call.notify.clone(),
                        group_jid: group_jid.as_ref().map(ToString::to_string),
                        is_video: *is_video,
                        is_group: group_jid.is_some(),
                        status: "incoming".to_string(),
                        timestamp: ts,
                    });
                }
                CallAction::OfferNotice {
                    call_id,
                    call_creator,
                    is_video,
                    is_group,
                } => {
                    let _ = store.upsert_call(&CallRecord {
                        call_id: call_id.clone(),
                        caller_jid: call_creator.to_string(),
                        caller_name: call.notify.clone(),
                        group_jid: None,
                        is_video: *is_video,
                        is_group: *is_group,
                        status: "incoming".to_string(),
                        timestamp: ts,
                    });
                }
                CallAction::Terminate {
                    call_id,
                    call_creator,
                    reason,
                    ..
                } => {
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

fn collect_lid_pair(primary: &str, alt: Option<&Jid>, pairs: &mut Vec<(String, String)>) {
    let Some(alt_jid) = alt else {
        return;
    };
    let alt_str = alt_jid.to_string();
    if primary.ends_with("@lid") && alt_str.ends_with("@s.whatsapp.net") {
        pairs.push((primary.to_string(), alt_str));
    } else if alt_str.ends_with("@lid") && primary.ends_with("@s.whatsapp.net") {
        pairs.push((alt_str, primary.to_string()));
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

fn meta_from_upload(upload: &whatsapp_rust::upload::UploadResponse) -> UploadedMediaMeta {
    UploadedMediaMeta {
        url: upload.url.clone(),
        direct_path: upload.direct_path.clone(),
        media_key: upload.media_key.to_vec(),
        file_sha256: upload.file_sha256.to_vec(),
        file_enc_sha256: upload.file_enc_sha256.to_vec(),
        file_length: upload.file_length,
        media_key_timestamp: upload.media_key_timestamp,
        streaming_sidecar: upload.streaming_sidecar.clone(),
    }
}

fn ts_to_datetime(secs: i64) -> DateTime<Utc> {
    ts_to_opt(secs).unwrap_or_else(Utc::now)
}

fn ts_to_opt(secs: i64) -> Option<DateTime<Utc>> {
    Utc.timestamp_opt(secs, 0).single()
}

fn apply_context_info(ctx: Option<&wa::ContextInfo>, out: &mut ExtractedMessageFields) {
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

fn format_poll(poll: &wa::message::PollCreationMessage) -> String {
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

/// Pure extractor converting wrapped/base `wa::Message` payloads into storage actions.
pub fn extract_message_payload(raw_msg: &wa::Message) -> ExtractedEvent {
    use wa::message::protocol_message::Type as ProtocolType;

    // Check reactions and protocol edits/revokes before/on base message.
    let base = raw_msg.get_base_message();

    if let Some(react) = base.reaction_message.as_option()
        && let Some(key) = react.key.as_option()
        && let Some(target_id) = key.id.clone()
    {
        return ExtractedEvent::Reaction {
            target_id,
            target_chat_jid: key.remote_jid.clone(),
            emoji: react.text.clone().unwrap_or_default(),
        };
    }

    if let Some(pm) = base.protocol_message.as_option()
        && let Some(key) = pm.key.as_option()
        && let Some(target_id) = key.id.clone()
    {
        if pm.r#type == Some(ProtocolType::REVOKE) {
            return ExtractedEvent::Revoke {
                target_id,
                target_chat_jid: key.remote_jid.clone(),
            };
        }
        if pm.r#type == Some(ProtocolType::MESSAGE_EDIT) || pm.edited_message.as_option().is_some()
        {
            let edited_text = pm
                .edited_message
                .as_option()
                .and_then(|em| em.get_base_message().text_content())
                .unwrap_or("")
                .to_string();
            return ExtractedEvent::Edit {
                target_id,
                target_chat_jid: key.remote_jid.clone(),
                new_content: edited_text,
            };
        }
    }

    let mut out = ExtractedMessageFields {
        content: base.text_content().unwrap_or("").to_string(),
        ..Default::default()
    };

    if let Some(ext) = base.extended_text_message.as_option() {
        apply_context_info(ext.context_info.as_option(), &mut out);
    }

    if let Some(doc) = base.document_message.as_option() {
        out.media_type = Some("document".to_string());
        out.filename = doc.file_name.clone().or_else(|| doc.title.clone());
        out.mime_type = doc.mimetype.clone();
        out.direct_path = doc.direct_path.clone();
        out.media_url = doc.url.clone();
        out.media_key = doc.media_key.clone();
        out.file_sha256 = doc.file_sha256.clone();
        out.file_enc_sha256 = doc.file_enc_sha256.clone();
        out.file_length = doc.file_length;
        apply_context_info(doc.context_info.as_option(), &mut out);
        if out.content.is_empty() {
            out.content = doc.caption.clone().unwrap_or_default();
        }
    } else if let Some(img) = base.image_message.as_option() {
        out.media_type = Some("image".to_string());
        out.mime_type = img.mimetype.clone();
        out.direct_path = img.direct_path.clone();
        out.media_url = img.url.clone();
        out.media_key = img.media_key.clone();
        out.file_sha256 = img.file_sha256.clone();
        out.file_enc_sha256 = img.file_enc_sha256.clone();
        out.file_length = img.file_length;
        apply_context_info(img.context_info.as_option(), &mut out);
        if out.content.is_empty() {
            out.content = img.caption.clone().unwrap_or_default();
        }
    } else if let Some(vid) = base.video_message.as_option() {
        out.media_type = Some("video".to_string());
        out.mime_type = vid.mimetype.clone();
        out.direct_path = vid.direct_path.clone();
        out.media_url = vid.url.clone();
        out.media_key = vid.media_key.clone();
        out.file_sha256 = vid.file_sha256.clone();
        out.file_enc_sha256 = vid.file_enc_sha256.clone();
        out.file_length = vid.file_length;
        apply_context_info(vid.context_info.as_option(), &mut out);
        if out.content.is_empty() {
            out.content = vid.caption.clone().unwrap_or_default();
        }
    } else if let Some(aud) = base.audio_message.as_option() {
        out.media_type = Some("audio".to_string());
        out.mime_type = aud.mimetype.clone();
        out.direct_path = aud.direct_path.clone();
        out.media_url = aud.url.clone();
        out.media_key = aud.media_key.clone();
        out.file_sha256 = aud.file_sha256.clone();
        out.file_enc_sha256 = aud.file_enc_sha256.clone();
        out.file_length = aud.file_length;
        apply_context_info(aud.context_info.as_option(), &mut out);
    } else if let Some(stk) = base.sticker_message.as_option() {
        out.media_type = Some("sticker".to_string());
        out.mime_type = stk.mimetype.clone();
        out.direct_path = stk.direct_path.clone();
        out.media_url = stk.url.clone();
        out.media_key = stk.media_key.clone();
        out.file_sha256 = stk.file_sha256.clone();
        out.file_enc_sha256 = stk.file_enc_sha256.clone();
        out.file_length = stk.file_length;
        apply_context_info(stk.context_info.as_option(), &mut out);
    } else if let Some(poll) = base
        .poll_creation_message
        .as_option()
        .or_else(|| base.poll_creation_message_v2.as_option())
        .or_else(|| base.poll_creation_message_v3.as_option())
    {
        out.media_type = Some("poll".to_string());
        out.content = format_poll(poll);
        apply_context_info(poll.context_info.as_option(), &mut out);
    } else if let Some(contact) = base.contact_message.as_option() {
        out.media_type = Some("contact".to_string());
        out.content = format_contact_card(contact);
        apply_context_info(contact.context_info.as_option(), &mut out);
    } else if let Some(arr) = base.contacts_array_message.as_option() {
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
        apply_context_info(arr.context_info.as_option(), &mut out);
    } else if let Some(loc) = base.location_message.as_option() {
        out.media_type = Some("location".to_string());
        out.content = format_location(loc);
        apply_context_info(loc.context_info.as_option(), &mut out);
    } else if let Some(live) = base.live_location_message.as_option() {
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
        apply_context_info(live.context_info.as_option(), &mut out);
    } else if let Some(ev) = base.event_message.as_option() {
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
        apply_context_info(ev.context_info.as_option(), &mut out);
    }

    ExtractedEvent::Message(out)
}

fn escape_vcard_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | ';' | ',' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn extract_vcard_phone(vcard: &str) -> Option<String> {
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

fn format_contact_card(contact: &wa::message::ContactMessage) -> String {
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

fn format_location(loc: &wa::message::LocationMessage) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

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
            "BEGIN:VCARD\nVERSION:3.0\nFN:Jane Doe\nTEL;type=CELL:+15550001234\nEND:VCARD"
                .to_string(),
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
}
