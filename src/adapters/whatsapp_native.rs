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
use whatsapp_rust::features::{MediaRetryResult, MediaReuploadRequest};
use whatsapp_rust::http::UreqHttpClient;
use whatsapp_rust::prelude::{
    Client, EditOptions, Event, EventKind, Jid, MessageBuilderExt, MessageExt, MessageId,
    MessageRef, RunCompletionReason, SqliteStore, TokioRuntime,
};
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::send::RevokeType;
use whatsapp_rust::transport::TokioWebSocketTransportFactory;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::pair_code::PairCodeOptions;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::config::{AppConfig, QrMode};
use crate::domain::jid::{extract_phone, normalize_recipient};
use crate::domain::media::{
    MediaCategory, UploadedMediaMeta, build_media_message, detect_media, sanitize_filename,
};
use crate::domain::models::{
    ActionResult, DownloadResult, GroupInfo, HealthResponse, MessageRecord, SendResult,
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
use crate::storage::sqlite::{SqliteMessageStore, UpsertChat, UpsertContact, UpsertMessage};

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
            client_slot: Arc::new(RwLock::new(None)),
        })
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

        let health = self.health.clone();
        let store = self.store.clone();
        let pairing = self.pairing.clone();
        let qr_mode = self.config.qr_mode;
        let browser_base = self.config.local_browser_base_url();
        let session_db_for_events = self.config.session_db_path();
        let qr_visible = Arc::new(AtomicBool::new(false));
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
            EventKind::ContactUpdated,
            EventKind::ContactUpdate,
            EventKind::GroupUpdate,
        ];

        builder = builder.on_event_for(watched_kinds, move |event, _client| {
            let health = health.clone();
            let store = store.clone();
            let pairing = pairing.clone();
            let browser_base = browser_base.clone();
            let session_db = session_db_for_events.clone();
            let qr_visible = qr_visible.clone();
            async move {
                handle_protocol_event(
                    &event,
                    &health,
                    &store,
                    &pairing,
                    qr_mode,
                    &browser_base,
                    &session_db,
                    &qr_visible,
                )
                .await;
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

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Poll sent to {recipient}"),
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
        let safe_file = sanitize_filename(record.filename.as_deref().unwrap_or("attachment"));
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

#[allow(clippy::too_many_arguments)]
async fn handle_protocol_event(
    event: &Event,
    health: &ProtocolHealth,
    store: &SqliteMessageStore,
    pairing: &PairingHub,
    qr_mode: QrMode,
    browser_base_url: &str,
    session_db_path: &Path,
    qr_visible: &AtomicBool,
) {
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
                            if let Err(err) = open_pairing_window(&url) {
                                warn!(
                                    "no se pudo abrir navegador automáticamente ({err}); abre la URL manualmente"
                                );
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
            if let Err(err) = store.upsert_messages_batch(&records) {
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
        Event::ContactUpdated(_) => {
            health.record_event("contact_updated");
        }
        _ => {}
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

fn open_pairing_window(url: &str) -> Result<(), String> {
    use std::process::Stdio;
    let app_arg = format!("--app={url}");

    for bin in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ] {
        if let Ok(_child) = std::process::Command::new(bin)
            .args([app_arg.as_str(), "--window-size=380,520", "--no-first-run"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            return Ok(());
        }
    }

    std::process::Command::new("xdg-open")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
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
    }

    ExtractedEvent::Message(out)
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
    }
}
