//! Cross-chat reply-quote isolation, audit correlation headers, and two-step `--confirm-send` staging.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use crate::domain::jid::normalize_recipient;
use crate::domain::models::DraftConfirmation;
use crate::error::{AppError, AppResult};

const PENDING_SEND_TTL_SECS: i64 = 300;
const PENDING_SEND_MAX_ENTRIES: usize = 64;

/// Internal HTTP header indicating that the local MCP caller has already written an `audit.jsonl` record.
pub const INTERNAL_AUDITED_HEADER: &str = "x-wa-mcp-audited";

pub(super) fn parse_jid_set(raw: Option<&str>) -> AppResult<Option<HashSet<String>>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(list) => {
            let mut set = HashSet::new();
            for item in list.split(',') {
                let trimmed = item.trim();
                if !trimmed.is_empty() {
                    set.insert(normalize_recipient(trimmed)?);
                }
            }
            Ok(if set.is_empty() { None } else { Some(set) })
        }
    }
}

pub(super) fn validate_jid_allowlists(
    raw_target: &str,
    candidates: &[String],
    allowed_recipients: Option<&HashSet<String>>,
    allowed_chats: Option<&HashSet<String>>,
) -> AppResult<()> {
    let primary = normalize_recipient(raw_target)?;
    let mut normalized_candidates = vec![primary.clone()];
    for cand in candidates {
        if let Ok(norm) = normalize_recipient(cand)
            && !normalized_candidates.contains(&norm)
        {
            normalized_candidates.push(norm);
        }
    }

    if let Some(allowed) = allowed_recipients
        && !normalized_candidates.iter().any(|c| allowed.contains(c))
    {
        return Err(AppError::Validation(format!(
            "recipient '{primary}' is not in the configured allowlist"
        )));
    }
    if let Some(chats) = allowed_chats
        && !normalized_candidates.iter().any(|c| chats.contains(c))
    {
        return Err(AppError::Validation(format!(
            "recipient '{primary}' is not in the configured --allow-chats allowlist"
        )));
    }
    Ok(())
}

/// Verifies that a quoted message's conversation matches the outbound target conversation
/// (including `LID <-> PN` aliases), blocking cross-chat reply-quote exfiltration.
pub fn validate_reply_quote_isolation(
    quoted_message_id: &str,
    quoted_chat_candidates: &[String],
    target_candidates: &[String],
) -> AppResult<()> {
    let matches = !quoted_chat_candidates.is_empty() && !target_candidates.is_empty() && {
        let norm_quoted: HashSet<String> = quoted_chat_candidates
            .iter()
            .map(|c| normalize_recipient(c).unwrap_or_else(|_| c.trim().to_string()))
            .collect();
        target_candidates.iter().any(|cand| {
            let norm = normalize_recipient(cand).unwrap_or_else(|_| cand.trim().to_string());
            norm_quoted.contains(&norm)
        })
    };
    if !matches {
        return Err(AppError::Validation(format!(
            "cross_chat_quote_blocked: quoted message '{quoted_message_id}' was not found in the target conversation"
        )));
    }
    Ok(())
}

/// Pending mutating action staged for explicit two-step `confirm_send` execution.
#[derive(Debug, Clone)]
pub enum PendingSendAction {
    SendText {
        recipient: String,
        message: String,
        reply_to_message_id: Option<String>,
        mentions: Vec<String>,
        typing_seconds: u8,
    },
    SendFile {
        recipient: String,
        media_path: String,
        caption: Option<String>,
        reply_to_message_id: Option<String>,
        as_document: bool,
        view_once: bool,
    },
    SendAudio {
        recipient: String,
        media_path: String,
        reply_to_message_id: Option<String>,
        view_once: bool,
    },
    SendSticker {
        recipient: String,
        media_path: String,
        audio_path: Option<String>,
        reply_to_message_id: Option<String>,
    },
    ScheduleText {
        recipient: String,
        message: String,
        send_at: DateTime<Utc>,
        reply_to_message_id: Option<String>,
        mentions: Vec<String>,
    },
    ForwardMessage {
        source_chat_jid: String,
        message_id: String,
        target_recipient: String,
    },
    SendPoll {
        recipient: String,
        question: String,
        options: Vec<String>,
        selectable_count: u32,
    },
    DeleteMessage {
        chat_jid: String,
        message_id: String,
        admin_sender_jid: Option<String>,
    },
    ClearChat {
        chat_jid: String,
        delete_starred: bool,
        delete_media: bool,
    },
    DeleteChat {
        chat_jid: String,
        delete_media: bool,
    },
    SendLocation {
        recipient: String,
        latitude: f64,
        longitude: f64,
        name: Option<String>,
        address: Option<String>,
    },
    SendContact {
        recipient: String,
        display_name: String,
        phone_number: String,
        organization: Option<String>,
    },
}

#[derive(Debug)]
struct PendingEntry {
    action: PendingSendAction,
    expires_at: DateTime<Utc>,
}

/// Ephemeral single-use in-memory store for two-step `--confirm-send` drafts.
#[derive(Debug, Default)]
pub struct PendingSendStore {
    entries: Mutex<HashMap<String, PendingEntry>>,
}

impl PendingSendStore {
    /// Creates an empty single-use draft confirmation store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stages a mutating action without a resolved contact display name.
    pub fn stage(
        &self,
        action_label: &str,
        recipient: &str,
        preview: &str,
        action: PendingSendAction,
    ) -> DraftConfirmation {
        self.stage_with_name(action_label, recipient, None, preview, action)
    }

    /// Stages a mutating action with an optional resolved `recipient_name` (300s TTL, max 64 entries).
    pub fn stage_with_name(
        &self,
        action_label: &str,
        recipient: &str,
        recipient_name: Option<String>,
        preview: &str,
        action: PendingSendAction,
    ) -> DraftConfirmation {
        let now = Utc::now();
        let token = Uuid::new_v4().to_string();
        let expires_at = now + Duration::seconds(PENDING_SEND_TTL_SECS);

        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| v.expires_at > now);
        if map.len() >= PENDING_SEND_MAX_ENTRIES
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, v)| v.expires_at)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
        map.insert(token.clone(), PendingEntry { action, expires_at });

        DraftConfirmation {
            status: "confirmation_required".to_string(),
            confirm_token: token,
            expires_in_seconds: PENDING_SEND_TTL_SECS as u64,
            action: action_label.to_string(),
            recipient: recipient.to_string(),
            recipient_name,
            preview: preview.chars().take(180).collect(),
        }
    }

    /// Atomically pops and returns a staged action if `token` is valid and unexpired.
    pub fn take(&self, token: &str) -> AppResult<PendingSendAction> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation(
                "confirm_token must not be empty".to_string(),
            ));
        }
        let now = Utc::now();
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| v.expires_at > now);
        map.remove(trimmed).map(|e| e.action).ok_or_else(|| {
            AppError::NotFound(
                "confirmation token is invalid, expired, or already used".to_string(),
            )
        })
    }
}
