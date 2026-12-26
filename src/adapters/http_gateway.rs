use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::Serialize;
use tracing::debug;

use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, CallLinkInfo, ChatLabelsSnapshot,
    CommunitySummary, DownloadResult, GroupDetails, GroupInfo, GroupInviteOutcome,
    GroupMembershipRequestInfo, HealthResponse, LockedChatsStatus, NewsletterMessageSummary,
    NewsletterSummary, NumberCheckResult, OutboundSafetyStatus, PollResults, ProfilePictureInfo,
    RelinkStatus, SendResult,
};
use crate::domain::security::{
    INTERNAL_AUDITED_HEADER, load_existing_api_token, read_active_api_url,
};
use crate::domain::telemetry::UsageSummary;
use crate::domain::updater::{UpdateApplyResult, UpdateStatus};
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
    #[serde(skip_serializing_if = "is_false")]
    as_document: bool,
    #[serde(skip_serializing_if = "is_false")]
    view_once: bool,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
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
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to_message_id: Option<&'a str>,
    #[serde(skip_serializing_if = "is_false")]
    view_once: bool,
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
    /// Pass `false` for `allow_url_reload` or `allow_token_reload` when the caller
    /// configured an explicit CLI/env override that must never be overwritten from disk.
    pub fn with_store_discovery(
        mut self,
        store_dir: PathBuf,
        allow_url_reload: bool,
        allow_token_reload: bool,
    ) -> Self {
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
                        && err.is_connect()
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

    async fn post_json_with_timeout<B: Serialize, R: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        timeout: Duration,
    ) -> AppResult<R> {
        let audited = self.audited_by_caller;
        self.send_json(path, |client, url| {
            let mut req = client.post(url).json(body).timeout(timeout);
            if audited {
                req = req.header(INTERNAL_AUDITED_HEADER, "1");
            }
            req
        })
        .await
    }
}

fn interactive_wait_timeout(wait_seconds: u64) -> Duration {
    Duration::from_secs(wait_seconds.min(180).saturating_add(15).max(30))
}

#[derive(Serialize)]
struct RequestUnlockBody {
    ttl_seconds: u64,
    wait_seconds: u64,
    open_browser: bool,
}

#[derive(Serialize)]
struct VerifyUnlockBody<'a> {
    code: &'a str,
    ttl_seconds: Option<u64>,
}

#[derive(Serialize)]
struct EmptyBody {}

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
                as_document: false,
                view_once: false,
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
        self.send_file_with_options(recipient, media_path, caption, None, false, false)
            .await
    }

    async fn send_file_with_reply(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        self.send_file_with_options(
            recipient,
            media_path,
            caption,
            reply_to_message_id,
            false,
            false,
        )
        .await
    }

    async fn send_file_with_options(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
        reply_to_message_id: Option<&str>,
        as_document: bool,
        view_once: bool,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send",
            &SendRequestBody {
                recipient,
                message: caption,
                media_path: Some(media_path),
                reply_to_message_id,
                mentions: None,
                typing_seconds: 0,
                as_document,
                view_once,
            },
        )
        .await
    }

    async fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult> {
        self.send_audio_with_options(recipient, media_path, None, false)
            .await
    }

    async fn send_audio_with_options(
        &self,
        recipient: &str,
        media_path: &str,
        reply_to_message_id: Option<&str>,
        view_once: bool,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-audio",
            &SendAudioBody {
                recipient,
                media_path,
                reply_to_message_id,
                view_once,
            },
        )
        .await
    }

    async fn send_sticker(
        &self,
        recipient: &str,
        media_path: &str,
        audio_path: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-sticker",
            &serde_json::json!({
                "recipient": recipient,
                "media_path": media_path,
                "audio_path": audio_path,
                "reply_to_message_id": reply_to_message_id,
            }),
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

    async fn locked_chats_status(&self) -> AppResult<LockedChatsStatus> {
        self.get_json("/api/locked/status").await
    }

    async fn request_locked_chats_unlock(
        &self,
        ttl_secs: u64,
        wait_seconds: u64,
        open_browser: bool,
    ) -> AppResult<LockedChatsStatus> {
        self.post_json_with_timeout(
            "/api/locked/request-unlock",
            &RequestUnlockBody {
                ttl_seconds: ttl_secs,
                wait_seconds,
                open_browser,
            },
            interactive_wait_timeout(wait_seconds),
        )
        .await
    }

    async fn lock_chats_session(&self) -> AppResult<ActionResult> {
        self.post_json("/api/locked/lock", &EmptyBody {}).await
    }

    async fn archive_chat(&self, chat_jid: &str, archived: bool) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/archive",
            &serde_json::json!({ "chat_jid": chat_jid, "archived": archived }),
        )
        .await
    }

    async fn pin_chat(&self, chat_jid: &str, pinned: bool) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/pin",
            &serde_json::json!({ "chat_jid": chat_jid, "pinned": pinned }),
        )
        .await
    }

    async fn mute_chat(
        &self,
        chat_jid: &str,
        muted: bool,
        duration_seconds: Option<u64>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/mute",
            &serde_json::json!({ "chat_jid": chat_jid, "muted": muted, "duration_seconds": duration_seconds }),
        )
        .await
    }

    async fn lock_chat(&self, chat_jid: &str, locked: bool) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/lock",
            &serde_json::json!({ "chat_jid": chat_jid, "locked": locked }),
        )
        .await
    }

    async fn star_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        from_me: bool,
        sender_jid: Option<&str>,
        starred: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/message/star",
            &serde_json::json!({
                "chat_jid": chat_jid,
                "message_id": message_id,
                "from_me": from_me,
                "sender_jid": sender_jid,
                "starred": starred
            }),
        )
        .await
    }

    async fn mark_chat_as_read(&self, chat_jid: &str, read: bool) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/mark-read",
            &serde_json::json!({ "chat_jid": chat_jid, "read": read }),
        )
        .await
    }

    async fn delete_message_for_me(
        &self,
        chat_jid: &str,
        message_id: &str,
        from_me: bool,
        sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/message/delete-for-me",
            &serde_json::json!({
                "chat_jid": chat_jid,
                "message_id": message_id,
                "from_me": from_me,
                "sender_jid": sender_jid
            }),
        )
        .await
    }

    async fn clear_chat(
        &self,
        chat_jid: &str,
        delete_starred: bool,
        delete_media: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/clear",
            &serde_json::json!({
                "chat_jid": chat_jid,
                "delete_starred": delete_starred,
                "delete_media": delete_media
            }),
        )
        .await
    }

    async fn delete_chat(&self, chat_jid: &str, delete_media: bool) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/delete",
            &serde_json::json!({ "chat_jid": chat_jid, "delete_media": delete_media }),
        )
        .await
    }

    async fn post_status_text(
        &self,
        text: &str,
        background_argb: Option<u32>,
        recipients: &[String],
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/status/text",
            &serde_json::json!({
                "text": text,
                "background_argb": background_argb,
                "recipients": recipients
            }),
        )
        .await
    }

    async fn post_status_media(
        &self,
        media_path: &str,
        caption: Option<&str>,
        recipients: &[String],
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/status/media",
            &serde_json::json!({
                "media_path": media_path,
                "caption": caption,
                "recipients": recipients
            }),
        )
        .await
    }

    async fn revoke_status(
        &self,
        message_id: &str,
        recipients: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/status/revoke",
            &serde_json::json!({ "message_id": message_id, "recipients": recipients }),
        )
        .await
    }

    async fn vote_poll(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
        selected_options: &[String],
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/poll/vote",
            &serde_json::json!({
                "chat_jid": chat_jid,
                "poll_message_id": poll_message_id,
                "selected_options": selected_options
            }),
        )
        .await
    }

    async fn get_poll_results(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
    ) -> AppResult<PollResults> {
        self.post_json(
            "/api/poll/results",
            &serde_json::json!({ "chat_jid": chat_jid, "poll_message_id": poll_message_id }),
        )
        .await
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
        self.post_json(
            "/api/event/create",
            &serde_json::json!({
                "chat_jid": chat_jid,
                "name": name,
                "description": description,
                "start_time": start_time,
                "end_time": end_time,
                "join_link": join_link,
                "extra_guests_allowed": extra_guests_allowed
            }),
        )
        .await
    }

    async fn respond_event(
        &self,
        chat_jid: &str,
        event_message_id: &str,
        response: &str,
        extra_guest_count: Option<i32>,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/event/respond",
            &serde_json::json!({
                "chat_jid": chat_jid,
                "event_message_id": event_message_id,
                "response": response,
                "extra_guest_count": extra_guest_count
            }),
        )
        .await
    }

    async fn get_group_info(&self, group_jid: &str) -> AppResult<GroupDetails> {
        self.post_json(
            "/api/group/info",
            &serde_json::json!({ "group_jid": group_jid }),
        )
        .await
    }

    async fn create_group(
        &self,
        subject: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/create",
            &serde_json::json!({ "subject": subject, "participants": participants }),
        )
        .await
    }

    async fn update_group_subject(
        &self,
        group_jid: &str,
        subject: &str,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/subject",
            &serde_json::json!({ "group_jid": group_jid, "subject": subject }),
        )
        .await
    }

    async fn update_group_description(
        &self,
        group_jid: &str,
        description: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/description",
            &serde_json::json!({ "group_jid": group_jid, "description": description }),
        )
        .await
    }

    async fn manage_group_participants(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/participants",
            &serde_json::json!({
                "group_jid": group_jid,
                "action": action,
                "participants": participants
            }),
        )
        .await
    }

    async fn get_group_invite_link(&self, group_jid: &str, reset: bool) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/invite-link",
            &serde_json::json!({ "group_jid": group_jid, "reset": reset }),
        )
        .await
    }

    async fn get_group_membership_requests(
        &self,
        group_jid: &str,
    ) -> AppResult<Vec<GroupMembershipRequestInfo>> {
        self.post_json(
            "/api/group/requests",
            &serde_json::json!({ "group_jid": group_jid }),
        )
        .await
    }

    async fn leave_group(&self, group_jid: &str) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/leave",
            &serde_json::json!({ "group_jid": group_jid }),
        )
        .await
    }

    async fn save_contact(
        &self,
        jid: &str,
        full_name: Option<&str>,
        first_name: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/contact/save",
            &serde_json::json!({ "jid": jid, "full_name": full_name, "first_name": first_name }),
        )
        .await
    }

    async fn remove_contact(&self, jid: &str) -> AppResult<ActionResult> {
        self.post_json("/api/contact/remove", &serde_json::json!({ "jid": jid }))
            .await
    }

    async fn list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> {
        self.get_json("/api/contacts/blocked").await
    }

    async fn set_contact_blocked(&self, jid: &str, blocked: bool) -> AppResult<ActionResult> {
        self.post_json(
            "/api/contact/block",
            &serde_json::json!({ "jid": jid, "blocked": blocked }),
        )
        .await
    }

    async fn get_profile_picture(
        &self,
        jid: &str,
        full_resolution: bool,
    ) -> AppResult<ProfilePictureInfo> {
        self.post_json(
            "/api/profile/picture",
            &serde_json::json!({ "jid": jid, "full_resolution": full_resolution }),
        )
        .await
    }

    async fn update_profile(
        &self,
        push_name: Option<&str>,
        status_text: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/profile/update",
            &serde_json::json!({ "push_name": push_name, "status_text": status_text }),
        )
        .await
    }

    async fn list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> {
        self.get_json("/api/newsletters").await
    }

    async fn manage_newsletter(
        &self,
        newsletter_jid: &str,
        action: &str,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/newsletter/manage",
            &serde_json::json!({ "newsletter_jid": newsletter_jid, "action": action }),
        )
        .await
    }

    async fn get_business_catalog(
        &self,
        jid: &str,
        limit: u32,
        after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        self.post_json(
            "/api/business/catalog",
            &serde_json::json!({ "jid": jid, "limit": limit, "after": after }),
        )
        .await
    }

    async fn get_business_collections(
        &self,
        jid: &str,
        limit: u32,
        after: Option<&str>,
    ) -> AppResult<BusinessPayload> {
        self.post_json(
            "/api/business/collections",
            &serde_json::json!({ "jid": jid, "limit": limit, "after": after }),
        )
        .await
    }

    async fn get_business_order(
        &self,
        jid: &str,
        order_id: &str,
        token: &str,
    ) -> AppResult<BusinessPayload> {
        self.post_json(
            "/api/business/order",
            &serde_json::json!({ "jid": jid, "order_id": order_id, "token": token }),
        )
        .await
    }

    async fn send_location(
        &self,
        recipient: &str,
        latitude: f64,
        longitude: f64,
        name: Option<&str>,
        address: Option<&str>,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-location",
            &serde_json::json!({
                "recipient": recipient,
                "latitude": latitude,
                "longitude": longitude,
                "name": name,
                "address": address,
            }),
        )
        .await
    }

    async fn send_contact(
        &self,
        recipient: &str,
        display_name: &str,
        phone_number: &str,
        organization: Option<&str>,
    ) -> AppResult<SendResult> {
        self.post_json(
            "/api/send-contact",
            &serde_json::json!({
                "recipient": recipient,
                "display_name": display_name,
                "phone_number": phone_number,
                "organization": organization,
            }),
        )
        .await
    }

    async fn check_numbers(&self, phones: &[String]) -> AppResult<Vec<NumberCheckResult>> {
        self.post_json(
            "/api/contacts/check-numbers",
            &serde_json::json!({ "phones": phones }),
        )
        .await
    }

    async fn trigger_relink(
        &self,
        wait_seconds: u64,
        open_browser: bool,
    ) -> AppResult<RelinkStatus> {
        self.post_json_with_timeout(
            "/api/auth/relink",
            &serde_json::json!({
                "wait_seconds": wait_seconds,
                "open_browser": open_browser,
            }),
            interactive_wait_timeout(wait_seconds),
        )
        .await
    }

    async fn check_update(&self, background: bool) -> AppResult<UpdateStatus> {
        self.post_json(
            "/api/update/check",
            &serde_json::json!({ "background": background }),
        )
        .await
    }

    async fn apply_update(&self, confirm_restart: bool) -> AppResult<UpdateApplyResult> {
        self.post_json(
            "/api/update/apply",
            &serde_json::json!({ "confirm_restart": confirm_restart }),
        )
        .await
    }

    async fn reject_call(&self, call_id: &str, caller_jid: &str) -> AppResult<ActionResult> {
        self.post_json(
            "/api/call/reject",
            &serde_json::json!({ "call_id": call_id, "caller_jid": caller_jid }),
        )
        .await
    }

    async fn create_call_link(&self, media: &str) -> AppResult<CallLinkInfo> {
        self.post_json("/api/call/link", &serde_json::json!({ "media": media }))
            .await
    }

    async fn list_labels(&self) -> AppResult<ChatLabelsSnapshot> {
        self.get_json("/api/labels").await
    }

    async fn manage_label(
        &self,
        action: &str,
        label_id: Option<&str>,
        name: Option<&str>,
        color: Option<i32>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/label/manage",
            &serde_json::json!({
                "action": action,
                "label_id": label_id,
                "name": name,
                "color": color,
            }),
        )
        .await
    }

    async fn set_chat_labels(
        &self,
        chat_jid: &str,
        action: &str,
        label_ids: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/labels",
            &serde_json::json!({
                "chat_jid": chat_jid,
                "action": action,
                "label_ids": label_ids,
            }),
        )
        .await
    }

    async fn update_group_settings(
        &self,
        group_jid: &str,
        announce_only: Option<bool>,
        locked_info: Option<bool>,
        ephemeral_seconds: Option<u32>,
        membership_approval: Option<bool>,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/settings",
            &serde_json::json!({
                "group_jid": group_jid,
                "announce_only": announce_only,
                "locked_info": locked_info,
                "ephemeral_seconds": ephemeral_seconds,
                "membership_approval": membership_approval,
            }),
        )
        .await
    }

    async fn handle_group_membership_requests(
        &self,
        group_jid: &str,
        action: &str,
        participants: &[String],
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/group/requests/handle",
            &serde_json::json!({
                "group_jid": group_jid,
                "action": action,
                "participants": participants,
            }),
        )
        .await
    }

    async fn join_group_by_invite(
        &self,
        invite: &str,
        preview_only: bool,
    ) -> AppResult<GroupInviteOutcome> {
        self.post_json(
            "/api/group/join",
            &serde_json::json!({
                "invite": invite,
                "preview_only": preview_only,
            }),
        )
        .await
    }

    async fn list_communities(&self) -> AppResult<Vec<CommunitySummary>> {
        self.get_json("/api/communities").await
    }

    #[allow(clippy::too_many_arguments)]
    async fn manage_community(
        &self,
        action: &str,
        community_jid: Option<&str>,
        name: Option<&str>,
        description: Option<&str>,
        subgroup_jids: &[String],
        participants: &[String],
        remove_orphan_members: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/community/manage",
            &serde_json::json!({
                "action": action,
                "community_jid": community_jid,
                "name": name,
                "description": description,
                "subgroup_jids": subgroup_jids,
                "participants": participants,
                "remove_orphan_members": remove_orphan_members,
            }),
        )
        .await
    }

    async fn get_newsletter_messages(
        &self,
        newsletter_jid: &str,
        count: u32,
        before_server_id: Option<u64>,
    ) -> AppResult<Vec<NewsletterMessageSummary>> {
        self.post_json(
            "/api/newsletter/messages",
            &serde_json::json!({
                "newsletter_jid": newsletter_jid,
                "count": count,
                "before_server_id": before_server_id,
            }),
        )
        .await
    }

    async fn set_outbound_kill_switch(&self, enabled: bool) -> AppResult<OutboundSafetyStatus> {
        self.post_json(
            "/api/security/kill-switch",
            &serde_json::json!({ "enabled": enabled }),
        )
        .await
    }
}

impl HttpWhatsAppGateway {
    /// Verifies a secret code directly against the running daemon (used by CLI `unlock`).
    pub async fn verify_locked_chats_code(
        &self,
        code: &str,
        ttl_seconds: Option<u64>,
    ) -> AppResult<LockedChatsStatus> {
        self.post_json(
            "/api/locked/verify",
            &VerifyUnlockBody { code, ttl_seconds },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::get;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    use super::*;
    use crate::domain::security::{api_token_path, write_active_api_url};

    async fn free_closed_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        drop(listener);
        format!("http://{addr}")
    }

    #[test]
    fn refresh_url_after_connect_error_updates_cache_and_respects_flag() {
        let tmp = TempDir::new().expect("tempdir");

        let disabled = HttpWhatsAppGateway::new("http://127.0.0.1:18785", None)
            .with_store_discovery(tmp.path().to_path_buf(), false, true);
        write_active_api_url(tmp.path(), "http://127.0.0.1:19999/").expect("write url");
        assert!(
            disabled
                .refresh_url_after_connect_error("http://127.0.0.1:18785")
                .is_none()
        );

        let enabled = HttpWhatsAppGateway::new("http://127.0.0.1:18785", None)
            .with_store_discovery(tmp.path().to_path_buf(), true, true);
        assert_eq!(
            enabled
                .refresh_url_after_connect_error("http://127.0.0.1:18785")
                .as_deref(),
            Some("http://127.0.0.1:19999")
        );
        // Same URL on disk must return None to prevent retry loops.
        assert!(
            enabled
                .refresh_url_after_connect_error("http://127.0.0.1:19999")
                .is_none()
        );
    }

    #[tokio::test]
    async fn send_json_retries_once_on_connect_error_and_reloads_token() {
        let tmp = TempDir::new().expect("tempdir");
        let closed_url = free_closed_url().await;

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = hits.clone();
        let app = Router::new()
            .route(
                "/api/groups",
                get(
                    |State(counter): State<Arc<AtomicUsize>>, headers: HeaderMap| async move {
                        counter.fetch_add(1, Ordering::SeqCst);
                        let auth = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok());
                        if auth == Some("Bearer fresh-after-restart") {
                            (StatusCode::OK, "[]")
                        } else {
                            (StatusCode::UNAUTHORIZED, "{\"error\":\"unauthorized\"}")
                        }
                    },
                ),
            )
            .with_state(hits_clone);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let live_url = format!("http://{}", listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let gateway = HttpWhatsAppGateway::new(closed_url, Some("stale-token".to_string()))
            .with_store_discovery(tmp.path().to_path_buf(), true, true);

        // Simulate a daemon restart writing new .api_url + .api_token between
        // resolve_endpoint() and the TCP connect failure.
        let store_path = tmp.path().to_path_buf();
        let live_url_for_cb = live_url.clone();
        let attempts = AtomicUsize::new(0);
        let groups: Vec<GroupInfo> = gateway
            .send_json("/api/groups", |client, url| {
                if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    write_active_api_url(&store_path, &live_url_for_cb).expect("write .api_url");
                    std::fs::write(api_token_path(&store_path), "fresh-after-restart")
                        .expect("write .api_token");
                }
                client.get(url)
            })
            .await
            .expect("connect error should trigger one-shot URL + token reload");

        assert!(groups.is_empty());
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn send_json_does_not_retry_on_timeout_even_when_api_url_changes() {
        let tmp = TempDir::new().expect("tempdir");

        // Slow server simulates a POST /api/send accepted by the daemon whose response times out.
        let slow_hits = Arc::new(AtomicUsize::new(0));
        let slow_app = Router::new()
            .route(
                "/api/groups",
                get(|State(counter): State<Arc<AtomicUsize>>| async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    (StatusCode::OK, "[]")
                }),
            )
            .with_state(slow_hits.clone());
        let slow_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let slow_url = format!("http://{}", slow_listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            let _ = axum::serve(slow_listener, slow_app).await;
        });

        let fallback_hits = Arc::new(AtomicUsize::new(0));
        let fallback_app = Router::new()
            .route(
                "/api/groups",
                get(|State(counter): State<Arc<AtomicUsize>>| async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "[]")
                }),
            )
            .with_state(fallback_hits.clone());
        let fallback_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let fallback_url = format!("http://{}", fallback_listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            let _ = axum::serve(fallback_listener, fallback_app).await;
        });

        let mut gateway = HttpWhatsAppGateway::new(slow_url, None).with_store_discovery(
            tmp.path().to_path_buf(),
            true,
            true,
        );
        gateway.client = Client::builder()
            .timeout(Duration::from_millis(60))
            .build()
            .expect("short-timeout client");

        let store_path = tmp.path().to_path_buf();
        let fallback_url_cb = fallback_url.clone();
        let err = gateway
            .send_json::<_, Vec<GroupInfo>>("/api/groups", |client, url| {
                write_active_api_url(&store_path, &fallback_url_cb).expect("write .api_url");
                client.get(url)
            })
            .await
            .expect_err("read timeout must NOT retry against updated .api_url");

        assert!(err.to_string().contains("failed to reach daemon"));
        assert_eq!(slow_hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            fallback_hits.load(Ordering::SeqCst),
            0,
            "timeout after connecting must never trigger a duplicate retry"
        );
    }

    #[tokio::test]
    async fn interactive_unlock_and_relink_override_default_client_timeout() {
        use axum::routing::post;

        let app = Router::new()
            .route(
                "/api/locked/request-unlock",
                post(|| async move {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    (
                        StatusCode::OK,
                        "{\"unlocked\":true,\"expires_in_seconds\":86400}",
                    )
                }),
            )
            .route(
                "/api/auth/relink",
                post(|| async move {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    (
                        StatusCode::OK,
                        "{\"status\":\"awaiting_qr\",\"qr_url\":\"http://127.0.0.1:8787/qr\",\"message\":\"Scan QR\"}",
                    )
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let live_url = format!("http://{}", listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut gateway = HttpWhatsAppGateway::new(live_url, None);
        gateway.client = Client::builder()
            .timeout(Duration::from_millis(40))
            .build()
            .expect("short-timeout client");

        let status = gateway
            .request_locked_chats_unlock(86_400, 90, true)
            .await
            .expect("per-request interactive timeout must outlive default client timeout");
        assert!(status.unlocked);
        assert_eq!(status.expires_in_seconds, Some(86_400));

        let relink = gateway
            .trigger_relink(90, true)
            .await
            .expect("relink interactive timeout must outlive default client timeout");
        assert_eq!(relink.status, "awaiting_qr");
        assert_eq!(relink.qr_url.as_deref(), Some("http://127.0.0.1:8787/qr"));

        assert_eq!(interactive_wait_timeout(90), Duration::from_secs(105));
        assert_eq!(interactive_wait_timeout(500), Duration::from_secs(195));
    }
}
