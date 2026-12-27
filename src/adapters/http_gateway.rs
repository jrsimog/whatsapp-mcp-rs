//! HTTP client gateway forwarding `WhatsAppGateway` operations to the local daemon API.

mod chat_ops;
mod core_ops;
mod group_social_ops;
mod types;
mod v5_ops;

use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, RequestBuilder, StatusCode, Url};
use serde::Serialize;
use tracing::{debug, warn};

use self::types::VerifyUnlockBody;
use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, CallLinkInfo, ChatLabelsSnapshot,
    CommunitySummary, DownloadResult, GroupDetails, GroupInfo, GroupInviteOutcome,
    GroupMembershipRequestInfo, HealthResponse, LockedChatsStatus, NewsletterMessageSummary,
    NewsletterSummary, NumberCheckResult, OutboundSafetyStatus, PollResults, PresenceInfo,
    ProfilePictureInfo, RelinkStatus, SendResult,
};
use crate::domain::presence::PresenceWaitSecs;
use crate::domain::security::{
    INTERNAL_AUDITED_HEADER, is_loopback_bind, load_existing_api_token, read_active_api_url,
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
    configured_host: Option<String>,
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
    pub fn with_store_discovery(
        mut self,
        store_dir: PathBuf,
        allow_url_reload: bool,
        allow_token_reload: bool,
    ) -> Self {
        if allow_url_reload || allow_token_reload {
            let current_url = self.read_base_url();
            let configured_host = Url::parse(&current_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
            self.discovery = Some(StoreDiscovery {
                store_dir,
                allow_url_reload,
                allow_token_reload,
                configured_host,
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

    fn read_base_url(&self) -> String {
        match self.base_url.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn write_base_url(&self, value: String) {
        match self.base_url.write() {
            Ok(mut g) => *g = value,
            Err(poisoned) => *poisoned.into_inner() = value,
        }
    }

    fn read_api_token(&self) -> Option<String> {
        match self.api_token.read() {
            Ok(g) => g.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    fn write_api_token(&self, value: Option<String>) {
        match self.api_token.write() {
            Ok(mut g) => *g = value,
            Err(poisoned) => *poisoned.into_inner() = value,
        }
    }

    fn resolve_endpoint(&self) -> (String, Option<String>) {
        let mut url = self.read_base_url();
        let mut token = self.read_api_token();

        if let Some(ref disc) = self.discovery {
            if disc.allow_url_reload
                && let Some(active) = read_active_api_url(&disc.store_dir)
                && let Some(validated) =
                    validate_reloaded_api_url(&active, disc.configured_host.as_deref())
                && validated != url
            {
                debug!(old_url = %url, new_url = %validated, "discovered updated daemon .api_url");
                self.write_base_url(validated.clone());
                url = validated;
            }
            if disc.allow_token_reload
                && token.is_none()
                && let Ok(Some(fresh)) = load_existing_api_token(&disc.store_dir, None)
            {
                debug!("lazily loaded daemon .api_token from store_dir");
                self.write_api_token(Some(fresh.clone()));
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
        self.write_api_token(Some(fresh.clone()));
        Some(fresh)
    }

    fn refresh_url_after_connect_error(&self, failed_url: &str) -> Option<String> {
        let disc = self.discovery.as_ref()?;
        if !disc.allow_url_reload {
            return None;
        }
        let raw = read_active_api_url(&disc.store_dir)?;
        let fresh = validate_reloaded_api_url(&raw, disc.configured_host.as_deref())?;
        if fresh == failed_url {
            return None;
        }
        debug!(old_url = %failed_url, new_url = %fresh, "reloaded daemon .api_url after connection error");
        self.write_base_url(fresh.clone());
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

    pub(super) async fn get_json<R: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> AppResult<R> {
        self.send_json(path, |client, url| client.get(url)).await
    }

    pub(super) async fn post_json<B: Serialize, R: serde::de::DeserializeOwned>(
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

    pub(super) async fn post_json_with_timeout<B: Serialize, R: serde::de::DeserializeOwned>(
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

/// Validates a reloaded `.api_url` value before redirecting daemon requests and Bearer tokens.
fn validate_reloaded_api_url(raw: &str, configured_host: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        warn!(
            url = trimmed,
            "rejected reloaded .api_url with non-http(s) scheme"
        );
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        warn!(
            url = trimmed,
            "rejected reloaded .api_url with embedded credentials"
        );
        return None;
    }
    if parsed.query().is_some() || parsed.fragment().is_some() || !matches!(parsed.path(), "" | "/")
    {
        warn!(
            url = trimmed,
            "rejected reloaded .api_url with unexpected path/query/fragment"
        );
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let host_allowed =
        is_loopback_bind(&host) || configured_host.is_some_and(|expected| host == expected);
    if !host_allowed {
        warn!(
            url = trimmed,
            host = %host,
            "rejected reloaded .api_url targeting unexpected non-loopback host"
        );
        return None;
    }
    Some(trimmed.trim_end_matches('/').to_string())
}

pub(super) fn interactive_wait_timeout(wait_seconds: u64) -> Duration {
    Duration::from_secs(wait_seconds.min(180).saturating_add(15).max(30))
}

macro_rules! delegate_http_gateway {
    ($( $(#[$meta:meta])* fn $name:ident ( &self $(, $arg:ident : $ty:ty)* $(,)? ) -> $ret:ty => $target:ident ; )*) => {
        #[async_trait]
        impl WhatsAppGateway for HttpWhatsAppGateway {
            $(
                $(#[$meta])*
                async fn $name(&self $(, $arg : $ty)*) -> $ret {
                    self.$target($($arg),*).await
                }
            )*
        }
    };
}

delegate_http_gateway! {
    fn health(&self) -> AppResult<HealthResponse> => impl_health;
    fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> => impl_usage_stats;
    fn send_text(&self, recipient: &str, message: &str, reply_to_message_id: Option<&str>, mentions: &[String], typing_seconds: u8) -> AppResult<SendResult> => impl_send_text;
    fn send_file(&self, recipient: &str, media_path: &str, caption: Option<&str>) -> AppResult<SendResult> => impl_send_file;
    fn send_file_with_reply(&self, recipient: &str, media_path: &str, caption: Option<&str>, reply_to_message_id: Option<&str>) -> AppResult<SendResult> => impl_send_file_with_reply;
    fn send_file_with_options(&self, recipient: &str, media_path: &str, caption: Option<&str>, reply_to_message_id: Option<&str>, as_document: bool, view_once: bool) -> AppResult<SendResult> => impl_send_file_with_options;
    fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult> => impl_send_audio;
    fn send_audio_with_options(&self, recipient: &str, media_path: &str, reply_to_message_id: Option<&str>, view_once: bool) -> AppResult<SendResult> => impl_send_audio_with_options;
    fn send_sticker(&self, recipient: &str, media_path: &str, audio_path: Option<&str>, reply_to_message_id: Option<&str>) -> AppResult<SendResult> => impl_send_sticker;
    fn send_poll(&self, recipient: &str, question: &str, options: &[String], selectable_count: u32) -> AppResult<SendResult> => impl_send_poll;
    fn send_location(&self, recipient: &str, latitude: f64, longitude: f64, name: Option<&str>, address: Option<&str>) -> AppResult<SendResult> => impl_send_location;
    fn send_contact(&self, recipient: &str, display_name: &str, phone_number: &str, organization: Option<&str>) -> AppResult<SendResult> => impl_send_contact;
    fn download_media(&self, message_id: &str, chat_jid: &str, transcribe: bool) -> AppResult<DownloadResult> => impl_download_media;
    fn react_message(&self, chat_jid: &str, message_id: &str, emoji: &str, sender_jid: Option<&str>, from_me: bool) -> AppResult<ActionResult> => impl_react_message;
    fn edit_message(&self, chat_jid: &str, message_id: &str, new_text: &str) -> AppResult<ActionResult> => impl_edit_message;
    fn delete_message(&self, chat_jid: &str, message_id: &str, admin_sender_jid: Option<&str>) -> AppResult<ActionResult> => impl_delete_message;
    fn forward_message(&self, source_chat_jid: &str, message_id: &str, target_recipient: &str) -> AppResult<SendResult> => impl_forward_message;
    fn mark_read(&self, chat_jid: &str, message_ids: &[String], sender_jid: Option<&str>) -> AppResult<ActionResult> => impl_mark_read;
    fn fetch_history(&self, chat_jid: &str, count: u32) -> AppResult<ActionResult> => impl_fetch_history;
    fn list_groups(&self) -> AppResult<Vec<GroupInfo>> => impl_list_groups;
    fn locked_chats_status(&self) -> AppResult<LockedChatsStatus> => impl_locked_chats_status;
    fn request_locked_chats_unlock(&self, ttl_secs: u64, wait_seconds: u64, open_browser: bool) -> AppResult<LockedChatsStatus> => impl_request_locked_chats_unlock;
    fn lock_chats_session(&self) -> AppResult<ActionResult> => impl_lock_chats_session;
    fn archive_chat(&self, chat_jid: &str, archived: bool) -> AppResult<ActionResult> => impl_archive_chat;
    fn pin_chat(&self, chat_jid: &str, pinned: bool) -> AppResult<ActionResult> => impl_pin_chat;
    fn mute_chat(&self, chat_jid: &str, muted: bool, duration_seconds: Option<u64>) -> AppResult<ActionResult> => impl_mute_chat;
    fn lock_chat(&self, chat_jid: &str, locked: bool) -> AppResult<ActionResult> => impl_lock_chat;
    fn star_message(&self, chat_jid: &str, message_id: &str, from_me: bool, sender_jid: Option<&str>, starred: bool) -> AppResult<ActionResult> => impl_star_message;
    fn mark_chat_as_read(&self, chat_jid: &str, read: bool) -> AppResult<ActionResult> => impl_mark_chat_as_read;
    fn delete_message_for_me(&self, chat_jid: &str, message_id: &str, from_me: bool, sender_jid: Option<&str>) -> AppResult<ActionResult> => impl_delete_message_for_me;
    fn clear_chat(&self, chat_jid: &str, delete_starred: bool, delete_media: bool) -> AppResult<ActionResult> => impl_clear_chat;
    fn delete_chat(&self, chat_jid: &str, delete_media: bool) -> AppResult<ActionResult> => impl_delete_chat;
    fn post_status_text(&self, text: &str, background_argb: Option<u32>, recipients: &[String]) -> AppResult<SendResult> => impl_post_status_text;
    fn post_status_media(&self, media_path: &str, caption: Option<&str>, recipients: &[String]) -> AppResult<SendResult> => impl_post_status_media;
    fn revoke_status(&self, message_id: &str, recipients: &[String]) -> AppResult<ActionResult> => impl_revoke_status;
    fn vote_poll(&self, chat_jid: &str, poll_message_id: &str, selected_options: &[String]) -> AppResult<SendResult> => impl_vote_poll;
    fn get_poll_results(&self, chat_jid: &str, poll_message_id: &str) -> AppResult<PollResults> => impl_get_poll_results;
    fn create_event(&self, chat_jid: &str, name: &str, description: Option<&str>, start_time: Option<i64>, end_time: Option<i64>, join_link: Option<&str>, extra_guests_allowed: Option<bool>) -> AppResult<SendResult> => impl_create_event;
    fn respond_event(&self, chat_jid: &str, event_message_id: &str, response: &str, extra_guest_count: Option<i32>) -> AppResult<SendResult> => impl_respond_event;
    fn get_group_info(&self, group_jid: &str) -> AppResult<GroupDetails> => impl_get_group_info;
    fn create_group(&self, subject: &str, participants: &[String]) -> AppResult<ActionResult> => impl_create_group;
    fn update_group_subject(&self, group_jid: &str, subject: &str) -> AppResult<ActionResult> => impl_update_group_subject;
    fn update_group_description(&self, group_jid: &str, description: Option<&str>) -> AppResult<ActionResult> => impl_update_group_description;
    fn manage_group_participants(&self, group_jid: &str, action: &str, participants: &[String]) -> AppResult<ActionResult> => impl_manage_group_participants;
    fn get_group_invite_link(&self, group_jid: &str, reset: bool) -> AppResult<ActionResult> => impl_get_group_invite_link;
    fn get_group_membership_requests(&self, group_jid: &str) -> AppResult<Vec<GroupMembershipRequestInfo>> => impl_get_group_membership_requests;
    fn leave_group(&self, group_jid: &str) -> AppResult<ActionResult> => impl_leave_group;
    fn save_contact(&self, jid: &str, full_name: Option<&str>, first_name: Option<&str>) -> AppResult<ActionResult> => impl_save_contact;
    fn remove_contact(&self, jid: &str) -> AppResult<ActionResult> => impl_remove_contact;
    fn list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> => impl_list_blocked_contacts;
    fn set_contact_blocked(&self, jid: &str, blocked: bool) -> AppResult<ActionResult> => impl_set_contact_blocked;
    fn get_profile_picture(&self, jid: &str, full_resolution: bool) -> AppResult<ProfilePictureInfo> => impl_get_profile_picture;
    fn update_profile(&self, push_name: Option<&str>, status_text: Option<&str>) -> AppResult<ActionResult> => impl_update_profile;
    fn list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> => impl_list_newsletters;
    fn manage_newsletter(&self, newsletter_jid: &str, action: &str) -> AppResult<ActionResult> => impl_manage_newsletter;
    fn get_business_catalog(&self, jid: &str, limit: u32, after: Option<&str>) -> AppResult<BusinessPayload> => impl_get_business_catalog;
    fn get_business_collections(&self, jid: &str, limit: u32, after: Option<&str>) -> AppResult<BusinessPayload> => impl_get_business_collections;
    fn get_business_order(&self, jid: &str, order_id: &str, token: &str) -> AppResult<BusinessPayload> => impl_get_business_order;
    fn check_numbers(&self, phones: &[String]) -> AppResult<Vec<NumberCheckResult>> => impl_check_numbers;
    fn trigger_relink(&self, wait_seconds: u64, open_browser: bool) -> AppResult<RelinkStatus> => impl_trigger_relink;
    fn check_update(&self, background: bool) -> AppResult<UpdateStatus> => impl_check_update;
    fn apply_update(&self, confirm_restart: bool) -> AppResult<UpdateApplyResult> => impl_apply_update;
    fn reject_call(&self, call_id: &str, caller_jid: &str) -> AppResult<ActionResult> => impl_reject_call;
    fn create_call_link(&self, media: &str) -> AppResult<CallLinkInfo> => impl_create_call_link;
    fn list_labels(&self) -> AppResult<ChatLabelsSnapshot> => impl_list_labels;
    fn manage_label(&self, action: &str, label_id: Option<&str>, name: Option<&str>, color: Option<i32>) -> AppResult<ActionResult> => impl_manage_label;
    fn set_chat_labels(&self, chat_jid: &str, action: &str, label_ids: &[String]) -> AppResult<ActionResult> => impl_set_chat_labels;
    fn update_group_settings(&self, group_jid: &str, announce_only: Option<bool>, locked_info: Option<bool>, ephemeral_seconds: Option<u32>, membership_approval: Option<bool>) -> AppResult<ActionResult> => impl_update_group_settings;
    fn handle_group_membership_requests(&self, group_jid: &str, action: &str, participants: &[String]) -> AppResult<ActionResult> => impl_handle_group_membership_requests;
    fn join_group_by_invite(&self, invite: &str, preview_only: bool) -> AppResult<GroupInviteOutcome> => impl_join_group_by_invite;
    fn list_communities(&self) -> AppResult<Vec<CommunitySummary>> => impl_list_communities;
    #[allow(clippy::too_many_arguments)]
    fn manage_community(&self, action: &str, community_jid: Option<&str>, name: Option<&str>, description: Option<&str>, subgroup_jids: &[String], participants: &[String], remove_orphan_members: bool) -> AppResult<ActionResult> => impl_manage_community;
    fn get_newsletter_messages(&self, newsletter_jid: &str, count: u32, before_server_id: Option<u64>) -> AppResult<Vec<NewsletterMessageSummary>> => impl_get_newsletter_messages;
    fn check_presence(&self, jid: &str, wait_secs: PresenceWaitSecs) -> AppResult<PresenceInfo> => impl_check_presence;
    fn set_outbound_kill_switch(&self, enabled: bool) -> AppResult<OutboundSafetyStatus> => impl_set_outbound_kill_switch;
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
        assert!(
            enabled
                .refresh_url_after_connect_error("http://127.0.0.1:19999")
                .is_none()
        );
    }

    #[test]
    fn validate_reloaded_api_url_blocks_foreign_hosts_and_invalid_urls() {
        assert_eq!(
            validate_reloaded_api_url("http://127.0.0.1:19999/", Some("127.0.0.1")).as_deref(),
            Some("http://127.0.0.1:19999")
        );
        assert_eq!(
            validate_reloaded_api_url("https://localhost:8443", Some("127.0.0.1")).as_deref(),
            Some("https://localhost:8443")
        );
        assert_eq!(
            validate_reloaded_api_url("http://10.0.0.5:19999", Some("10.0.0.5")).as_deref(),
            Some("http://10.0.0.5:19999")
        );
        assert!(
            validate_reloaded_api_url("http://evil.example.com:19999", Some("127.0.0.1")).is_none()
        );
        assert!(validate_reloaded_api_url("file:///etc/passwd", Some("127.0.0.1")).is_none());
        let userinfo_url = format!("http://{}:{}@127.0.0.1:19999", "actor", uuid::Uuid::nil());
        assert!(validate_reloaded_api_url(&userinfo_url, Some("127.0.0.1")).is_none());
        assert!(
            validate_reloaded_api_url("http://127.0.0.1:19999/api", Some("127.0.0.1")).is_none()
        );
        assert!(
            validate_reloaded_api_url("http://127.0.0.1:19999?x=1", Some("127.0.0.1")).is_none()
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
