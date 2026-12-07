use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::Serialize;
use tracing::debug;

use crate::domain::models::{ActionResult, DownloadResult, GroupInfo, HealthResponse, SendResult};
use crate::domain::security::{
    INTERNAL_AUDITED_HEADER, load_existing_api_token, read_active_api_url,
};
use crate::domain::telemetry::UsageSummary;
use crate::error::{AppError, AppResult};
use crate::ports::gateway::WhatsAppGateway;

#[derive(Clone, Debug)]
struct StoreDiscovery {
    store_dir: PathBuf,
    allow_url_reload: bool,
    allow_token_reload: bool,
}

/// HTTP client implementing `WhatsAppGateway`, used by `mcp` and `health` commands
/// with a strict 30-second timeout, optional Bearer authentication, and optional
/// lazy discovery/reload of daemon `.api_token` and `.api_url` files from `store_dir`.
#[derive(Clone)]
pub struct HttpWhatsAppGateway {
    base_url: Arc<RwLock<String>>,
    api_token: Arc<RwLock<Option<String>>>,
    discovery: Option<StoreDiscovery>,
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
            base_url: Arc::new(RwLock::new(base_url)),
            api_token: Arc::new(RwLock::new(api_token)),
            discovery: None,
            audited_by_caller: false,
            client,
        }
    }

    /// Enables lazy discovery and one-shot reload of `store_dir/.api_token` and
    /// `store_dir/.api_url` for long-lived clients (such as `mcp`) that may start
    /// before the daemon creates its store files or outlive a daemon restart.
    ///
    /// Explicit CLI/env overrides (`explicit_api_url` / `explicit_api_token`) are
    /// always preserved and never overwritten from disk.
    pub fn with_store_discovery(
        mut self,
        store_dir: PathBuf,
        explicit_api_url: Option<&str>,
        explicit_api_token: Option<&str>,
    ) -> Self {
        let allow_url_reload = explicit_api_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none();
        let allow_token_reload = explicit_api_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none();
        if allow_url_reload || allow_token_reload {
            self.discovery = Some(StoreDiscovery {
                store_dir,
                allow_url_reload,
                allow_token_reload,
            });
        }
        self
    }

    /// Marks mutating HTTP requests with `x-wa-mcp-audited: 1` when the caller (`mcp-stdio`)
    /// already writes its own structured entry to `store/audit.jsonl`, preventing duplicate rows.
    pub fn with_caller_audit(mut self, enabled: bool) -> Self {
        self.audited_by_caller = enabled;
        self
    }

    fn resolve_endpoint(&self) -> (String, Option<String>) {
        let mut url = self
            .base_url
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut token = self
            .api_token
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        if let Some(ref disc) = self.discovery {
            if disc.allow_url_reload
                && let Some(active) = read_active_api_url(&disc.store_dir)
            {
                let trimmed = active.trim_end_matches('/').to_string();
                if !trimmed.is_empty() && trimmed != url {
                    debug!(old_url = %url, new_url = %trimmed, "discovered updated daemon .api_url");
                    *self.base_url.write().unwrap_or_else(|e| e.into_inner()) = trimmed.clone();
                    url = trimmed;
                }
            }
            if disc.allow_token_reload
                && token.is_none()
                && let Ok(Some(fresh)) = load_existing_api_token(&disc.store_dir, None)
            {
                debug!("lazily loaded daemon .api_token from store_dir");
                *self.api_token.write().unwrap_or_else(|e| e.into_inner()) = Some(fresh.clone());
                token = Some(fresh);
            }
        }

        (url, token)
    }

    fn refresh_token_after_unauthorized(&self, failed_token: Option<&str>) -> Option<String> {
        let disc = self.discovery.as_ref()?;
        if !disc.allow_token_reload {
            return None;
        }
        let fresh = load_existing_api_token(&disc.store_dir, None)
            .ok()
            .flatten()?;
        if Some(fresh.as_str()) == failed_token {
            return None;
        }
        debug!("reloaded daemon .api_token after HTTP 401");
        *self.api_token.write().unwrap_or_else(|e| e.into_inner()) = Some(fresh.clone());
        Some(fresh)
    }

    fn refresh_url_after_connect_error(&self, failed_url: &str) -> Option<String> {
        let disc = self.discovery.as_ref()?;
        if !disc.allow_url_reload {
            return None;
        }
        let fresh = read_active_api_url(&disc.store_dir)?
            .trim_end_matches('/')
            .to_string();
        if fresh.is_empty() || fresh == failed_url {
            return None;
        }
        debug!(old_url = %failed_url, new_url = %fresh, "reloaded daemon .api_url after connection error");
        *self.base_url.write().unwrap_or_else(|e| e.into_inner()) = fresh.clone();
        Some(fresh)
    }

    async fn send_json<F, R>(&self, path: &str, build_req: F) -> AppResult<R>
    where
        F: Fn(&Client, &str) -> RequestBuilder,
        R: serde::de::DeserializeOwned,
    {
        let (mut base_url, mut token) = self.resolve_endpoint();
        let mut retried = false;

        loop {
            let url = format!("{base_url}{path}");
            let mut req = build_req(&self.client, &url);
            if let Some(ref tok) = token {
                req = req.bearer_auth(tok);
            }

            let resp = match req.send().await {
                Ok(resp) => resp,
                Err(err) => {
                    if !retried
                        && let Some(fresh_url) = self.refresh_url_after_connect_error(&base_url)
                    {
                        base_url = fresh_url;
                        if let Some(fresh_tok) =
                            self.refresh_token_after_unauthorized(token.as_deref())
                        {
                            token = Some(fresh_tok);
                        }
                        retried = true;
                        continue;
                    }
                    return Err(AppError::Gateway(format!(
                        "failed to reach daemon at {url}: {err}"
                    )));
                }
            };

            let status = resp.status();
            let text = resp
                .text()
                .await
                .map_err(|e| AppError::Gateway(format!("failed reading daemon response: {e}")))?;

            if status == StatusCode::UNAUTHORIZED
                && !retried
                && let Some(fresh_tok) = self.refresh_token_after_unauthorized(token.as_deref())
            {
                token = Some(fresh_tok);
                retried = true;
                continue;
            }

            if !status.is_success() {
                return Err(AppError::Gateway(format!(
                    "daemon returned HTTP {status} from {path}: {text}"
                )));
            }

            return serde_json::from_str(&text)
                .map_err(|e| AppError::Gateway(format!("invalid JSON from daemon {path}: {e}")));
        }
    }

    async fn get_json<R: serde::de::DeserializeOwned>(&self, path: &str) -> AppResult<R> {
        self.send_json(path, |client, url| client.get(url)).await
    }

    async fn post_json<B: Serialize, R: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> AppResult<R> {
        let audited = self.audited_by_caller;
        self.send_json(path, |client, url| {
            let mut req = client.post(url).json(body);
            if audited {
                req = req.header(INTERNAL_AUDITED_HEADER, "1");
            }
            req
        })
        .await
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
