//! Chat state, locked chats, status, poll, and event HTTP gateway calls.

use super::types::{EmptyBody, RequestUnlockBody};
use super::{HttpWhatsAppGateway, interactive_wait_timeout};
use crate::domain::models::{ActionResult, LockedChatsStatus, PollResults, SendResult};
use crate::error::AppResult;

impl HttpWhatsAppGateway {
    pub(super) async fn impl_locked_chats_status(&self) -> AppResult<LockedChatsStatus> {
        self.get_json("/api/locked/status").await
    }

    pub(super) async fn impl_request_locked_chats_unlock(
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

    pub(super) async fn impl_lock_chats_session(&self) -> AppResult<ActionResult> {
        self.post_json("/api/locked/lock", &EmptyBody {}).await
    }

    pub(super) async fn impl_archive_chat(
        &self,
        chat_jid: &str,
        archived: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/archive",
            &serde_json::json!({ "chat_jid": chat_jid, "archived": archived }),
        )
        .await
    }

    pub(super) async fn impl_pin_chat(
        &self,
        chat_jid: &str,
        pinned: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/pin",
            &serde_json::json!({ "chat_jid": chat_jid, "pinned": pinned }),
        )
        .await
    }

    pub(super) async fn impl_mute_chat(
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

    pub(super) async fn impl_lock_chat(
        &self,
        chat_jid: &str,
        locked: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/lock",
            &serde_json::json!({ "chat_jid": chat_jid, "locked": locked }),
        )
        .await
    }

    pub(super) async fn impl_star_message(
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

    pub(super) async fn impl_mark_chat_as_read(
        &self,
        chat_jid: &str,
        read: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/mark-read",
            &serde_json::json!({ "chat_jid": chat_jid, "read": read }),
        )
        .await
    }

    pub(super) async fn impl_delete_message_for_me(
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

    pub(super) async fn impl_clear_chat(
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

    pub(super) async fn impl_delete_chat(
        &self,
        chat_jid: &str,
        delete_media: bool,
    ) -> AppResult<ActionResult> {
        self.post_json(
            "/api/chat/delete",
            &serde_json::json!({ "chat_jid": chat_jid, "delete_media": delete_media }),
        )
        .await
    }

    pub(super) async fn impl_post_status_text(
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

    pub(super) async fn impl_post_status_media(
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

    pub(super) async fn impl_revoke_status(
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

    pub(super) async fn impl_vote_poll(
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

    pub(super) async fn impl_get_poll_results(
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

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn impl_create_event(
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

    pub(super) async fn impl_respond_event(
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
}
