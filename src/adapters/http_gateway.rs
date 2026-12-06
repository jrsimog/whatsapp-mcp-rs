use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde::Serialize;

use crate::domain::models::{ActionResult, DownloadResult, GroupInfo, HealthResponse, SendResult};
use crate::domain::security::INTERNAL_AUDITED_HEADER;
use crate::domain::telemetry::UsageSummary;
use crate::error::{AppError, AppResult};
use crate::ports::gateway::WhatsAppGateway;

/// HTTP client implementing `WhatsAppGateway`, used by `mcp` and `health` commands
/// with a strict 30-second timeout and optional Bearer authentication.
#[derive(Clone)]
pub struct HttpWhatsAppGateway {
    base_url: String,
    api_token: Option<String>,
    audited_by_caller: bool,
    client: Client,
}

#[derive(Serialize)]
struct SendRequestBody<'a> {
    recipient: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    media_path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to_message_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mentions: Option<&'a [String]>,
    #[serde(skip_serializing_if = "is_zero_u8")]
    typing_seconds: u8,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

#[derive(Serialize)]
struct SendPollBody<'a> {
    recipient: &'a str,
    question: &'a str,
    options: &'a [String],
    selectable_count: u32,
}

#[derive(Serialize)]
struct SendAudioBody<'a> {
    recipient: &'a str,
    media_path: &'a str,
}

#[derive(Serialize)]
struct DownloadBody<'a> {
    message_id: &'a str,
    chat_jid: &'a str,
    transcribe: bool,
}

#[derive(Serialize)]
struct ReactBody<'a> {
    chat_jid: &'a str,
    message_id: &'a str,
    emoji: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sender_jid: Option<&'a str>,
    from_me: bool,
}

#[derive(Serialize)]
struct EditBody<'a> {
    chat_jid: &'a str,
    message_id: &'a str,
    new_text: &'a str,
}

#[derive(Serialize)]
struct DeleteBody<'a> {
    chat_jid: &'a str,
    message_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    admin_sender_jid: Option<&'a str>,
}

#[derive(Serialize)]
struct ForwardBody<'a> {
    source_chat_jid: &'a str,
    message_id: &'a str,
    target_recipient: &'a str,
}

#[derive(Serialize)]
struct MarkReadBody<'a> {
    chat_jid: &'a str,
    message_ids: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    sender_jid: Option<&'a str>,
}

#[derive(Serialize)]
struct FetchHistoryBody<'a> {
    chat_jid: &'a str,
    count: u32,
}

impl HttpWhatsAppGateway {
    pub fn new(base_url: impl Into<String>, api_token: Option<String>) -> Self {
        let base_url = base_url.into().trim_end_matches('/').to_string();
        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            base_url,
            api_token,
            audited_by_caller: false,
            client,
        }
    }

    /// Marks mutating HTTP requests with `x-wa-mcp-audited: 1` when the caller (`mcp-stdio`)
    /// already writes its own structured entry to `store/audit.jsonl`, preventing duplicate rows.
    pub fn with_caller_audit(mut self, enabled: bool) -> Self {
        self.audited_by_caller = enabled;
        self
    }

    async fn get_json<R: serde::de::DeserializeOwned>(&self, path: &str) -> AppResult<R> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.get(&url);
        if let Some(ref tok) = self.api_token {
            req = req.bearer_auth(tok);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| AppError::Gateway(format!("failed to reach daemon at {url}: {e}")))?;

        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| AppError::Gateway(format!("failed reading daemon response: {e}")))?;

        if !status.is_success() {
            return Err(AppError::Gateway(format!(
                "daemon returned HTTP {status} from {path}: {text}"
            )));
        }

        serde_json::from_str(&text)
            .map_err(|e| AppError::Gateway(format!("invalid JSON from daemon {path}: {e}")))
    }

    async fn post_json<B: Serialize, R: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> AppResult<R> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.client.post(&url).json(body);
        if let Some(ref tok) = self.api_token {
            req = req.bearer_auth(tok);
        }
        if self.audited_by_caller {
            req = req.header(INTERNAL_AUDITED_HEADER, "1");
        }

        let resp = req
            .send()
            .await
            .map_err(|e| AppError::Gateway(format!("failed to reach daemon at {url}: {e}")))?;

        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| AppError::Gateway(format!("failed reading daemon response: {e}")))?;

        if !status.is_success() {
            return Err(AppError::Gateway(format!(
                "daemon returned HTTP {status} from {path}: {text}"
            )));
        }

        serde_json::from_str(&text)
            .map_err(|e| AppError::Gateway(format!("invalid JSON from daemon {path}: {e}")))
    }
}

#[async_trait]
impl WhatsAppGateway for HttpWhatsAppGateway {
    async fn health(&self) -> AppResult<HealthResponse> {
        self.get_json("/api/health").await
    }

    async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
        self.get_json(&format!("/api/stats?window_hours={window_hours}"))
            .await
    }

    async fn send_text(
        &self,
        recipient: &str,
        message: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        typing_seconds: u8,
    ) -> AppResult<SendResult> {
        let mentions_opt = (!mentions.is_empty()).then_some(mentions);
        self.post_json(
            "/api/send",
            &SendRequestBody {
                recipient,
                message: Some(message),
                media_path: None,
                reply_to_message_id,
                mentions: mentions_opt,
                typing_seconds,
            },
        )
        .await
    }

    async fn send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send",
            &SendRequestBody {
                recipient,
                message: caption,
                media_path: Some(media_path),
                reply_to_message_id: None,
                mentions: None,
                typing_seconds: 0,
            },
        )
        .await
    }

    async fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-audio",
            &SendAudioBody {
                recipient,
                media_path,
            },
        )
        .await
    }

    async fn send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-poll",
            &SendPollBody {
                recipient,
                question,
                options,
                selectable_count,
            },
        )
        .await
    }

    async fn download_media(
        &self,
        message_id: &str,
        chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult> {
        self.post_json(
            "/api/download",
            &DownloadBody {
                message_id,
                chat_jid,
                transcribe,
            },
        )
        .await
    }

    async fn react_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        emoji: &str,
        sender_jid: Option<&str>,
        from_me: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/react",
            &ReactBody {
                chat_jid,
                message_id,
                emoji,
                sender_jid,
                from_me,
            },
        )
        .await
    }

    async fn edit_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_text: &str,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/edit",
            &EditBody {
                chat_jid,
                message_id,
                new_text,
            },
        )
        .await
    }

    async fn delete_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/delete",
            &DeleteBody {
                chat_jid,
                message_id,
                admin_sender_jid,
            },
        )
        .await
    }

    async fn forward_message(
        &self,
        source_chat_jid: &str,
        message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/forward",
            &ForwardBody {
                source_chat_jid,
                message_id,
                target_recipient,
            },
        )
        .await
    }

    async fn mark_read(
        &self,
        chat_jid: &str,
        message_ids: &[String],
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/mark-read",
            &MarkReadBody {
                chat_jid,
                message_ids,
                sender_jid,
            },
        )
        .await
    }

    async fn fetch_history(&self, chat_jid: &str, count: u32) -> AppResult<ActionResult> {
        self.post_json("/api/fetch-history", &FetchHistoryBody { chat_jid, count })
            .await
    }

    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
        self.get_json("/api/groups").await
    }
}
