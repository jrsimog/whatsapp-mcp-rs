use std::path::PathBuf;
use std::str::FromStr;

use chrono::Utc;
use tracing::{info, warn};
use whatsapp_rust::features::{
    ClearChatOptions, EventCreationParams, EventRef, EventResponseType, MediaDeletion, PollRef,
    PollVoteCiphertext, StarredMessages, StatusPrivacySetting, StatusSendOptions,
};
use whatsapp_rust::prelude::{Jid, MessageId, MessageRef, MessageSecret};
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::waproto::whatsapp as wa;

use super::NativeWhatsAppAdapter;
use crate::domain::browser::open_browser_window;
use crate::domain::media::{MediaCategory, detect_media};
use crate::domain::models::{
    ActionResult, GroupInfo, LockedChatsStatus, PollOptionSummary, PollResults, SendResult,
};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::{StoredEvent, StoredPollVote, UpsertChat};

impl NativeWhatsAppAdapter {
    pub(super) async fn impl_list_groups(&self) -> AppResult<Vec<GroupInfo>> {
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

    pub(super) async fn impl_locked_chats_status(&self) -> AppResult<LockedChatsStatus> {
        let expires = self.chat_lock.remaining_seconds();
        Ok(LockedChatsStatus {
            unlocked: expires.is_some(),
            expires_in_seconds: expires,
            unlock_url: None,
            message: None,
        })
    }

    pub(super) async fn impl_request_locked_chats_unlock(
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

    pub(super) async fn impl_lock_chats_session(&self) -> AppResult<ActionResult> {
        self.chat_lock.lock();
        Ok(ActionResult {
            success: true,
            message: "Locked chats session closed; hidden chats are invisible again.".to_string(),
            id: None,
        })
    }

    // --- Block 2A: Chat & Message Organization ---

    pub(super) async fn impl_archive_chat(
        &self,
        chat_jid: &str,
        archived: bool,
    ) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_pin_chat(
        &self,
        chat_jid: &str,
        pinned: bool,
    ) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_mute_chat(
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

    pub(super) async fn impl_lock_chat(
        &self,
        chat_jid: &str,
        locked: bool,
    ) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_star_message(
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

    pub(super) async fn impl_mark_chat_as_read(
        &self,
        chat_jid: &str,
        read: bool,
    ) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_delete_message_for_me(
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

    pub(super) async fn impl_clear_chat(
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

    pub(super) async fn impl_delete_chat(
        &self,
        chat_jid: &str,
        delete_media: bool,
    ) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_post_status_text(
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

    pub(super) async fn impl_post_status_media(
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

    pub(super) async fn impl_revoke_status(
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

    pub(super) async fn impl_vote_poll(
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

    pub(super) async fn impl_get_poll_results(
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

    pub(super) async fn impl_respond_event(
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
}
