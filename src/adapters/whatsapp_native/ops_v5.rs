//! Native `whatsapp-rust 0.9` implementations for VoIP call control, Business labels,
//! and Channel message inspection (with group/community ops in `ops_v5/groups_communities.rs`).

mod groups_communities;

use std::collections::{BTreeSet, HashMap};

use chrono::Utc;
use tracing::warn;
use whatsapp_rust::features::{ChatLabel, ChatLabelsSyncState};
use whatsapp_rust::prelude::Jid;
use whatsapp_rust::wacore::types::group_call::CallLinkMedia;

use super::NativeWhatsAppAdapter;
use super::events::ts_to_opt;
use super::extractor::{ExtractedEvent, extract_message_payload};
use crate::domain::models::{
    ActionResult, CallLinkInfo, CallRecord, ChatLabelsSnapshot, LabelInfo, NewsletterMessageSummary,
};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::SqliteMessageStore;

fn normalize_non_ad(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.split_once('@') {
        Some((user, server)) => format!("{}@{server}", user.split(':').next().unwrap_or(user)),
        None => trimmed.to_string(),
    }
}

pub(super) fn caller_matches_call(
    store: &SqliteMessageStore,
    caller_jid: &str,
    peer: &Jid,
    creator: &Jid,
) -> bool {
    let mut owner_set = BTreeSet::new();
    for jid in [peer, creator] {
        let base = jid.to_non_ad().to_string();
        owner_set.insert(normalize_non_ad(&base));
        for eq in store.resolve_jid_equivalents(&base) {
            owner_set.insert(normalize_non_ad(&eq));
        }
    }
    let caller_eqs = store.resolve_jid_equivalents(caller_jid);
    std::iter::once(caller_jid.to_string())
        .chain(caller_eqs)
        .any(|cand| owner_set.contains(&normalize_non_ad(&cand)))
}

impl NativeWhatsAppAdapter {
    /// Rejects an active incoming call over pure-Rust `voip-control` signaling after verifying ownership.
    pub(super) async fn impl_reject_call(
        &self,
        call_id: &str,
        caller_jid: &str,
    ) -> AppResult<ActionResult> {
        let trimmed_id = call_id.trim();
        if trimmed_id.is_empty() {
            return Err(AppError::Validation(
                "call_id must not be empty".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_caller, parsed_caller) = self.parse_jid(caller_jid)?;
        let cached = match self.active_calls.read() {
            Ok(guard) => guard.get(trimmed_id),
            Err(poisoned) => poisoned.into_inner().get(trimmed_id),
        };
        let had_cached = cached.is_some();
        let (peer, creator) = if let Some((peer, creator)) = cached {
            if !caller_matches_call(&self.store, &norm_caller, &peer, &creator) {
                return Err(AppError::Validation(format!(
                    "caller_jid '{norm_caller}' does not match active call '{trimmed_id}' owner"
                )));
            }
            (peer, creator)
        } else {
            (parsed_caller.clone(), parsed_caller)
        };

        client
            .voip()
            .reject_call(trimmed_id, &peer, &creator)
            .await
            .map_err(|e| AppError::Gateway(format!("failed rejecting call '{trimmed_id}': {e}")))?;

        if had_cached {
            match self.active_calls.write() {
                Ok(mut guard) => {
                    guard.remove(trimmed_id);
                }
                Err(poisoned) => {
                    poisoned.into_inner().remove(trimmed_id);
                }
            }
        }

        if let Err(err) = self.store.upsert_call(&CallRecord {
            call_id: trimmed_id.to_string(),
            caller_jid: norm_caller.clone(),
            caller_name: None,
            group_jid: None,
            is_video: false,
            is_group: false,
            status: "rejected".to_string(),
            timestamp: Utc::now(),
        }) {
            warn!(%err, call_id = trimmed_id, "failed persisting rejected call record");
        }

        Ok(ActionResult {
            success: true,
            message: format!("Rejected incoming call {trimmed_id} from {norm_caller}"),
            id: Some(trimmed_id.to_string()),
        })
    }

    /// Creates a reusable official WhatsApp voice or video call link.
    pub(super) async fn impl_create_call_link(&self, media: &str) -> AppResult<CallLinkInfo> {
        let link_media = match media.trim().to_ascii_lowercase().as_str() {
            "audio" | "voice" | "" => CallLinkMedia::Audio,
            "video" => CallLinkMedia::Video,
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported call link media '{other}': expected voice, audio, or video"
                )));
            }
        };
        let client = self.active_client()?;
        let created = client
            .voip()
            .create_call_link(link_media)
            .await
            .map_err(|e| AppError::Gateway(format!("failed creating call link: {e}")))?;
        let segment = created.media.url_segment();
        let url = format!("https://call.whatsapp.com/{segment}/{}", created.token);
        Ok(CallLinkInfo {
            token: created.token,
            media: segment.to_string(),
            url,
        })
    }

    /// Reads custom Business labels and chat-to-label memberships, rebuilding app-state if uninitialized.
    pub(super) async fn impl_list_labels(&self) -> AppResult<ChatLabelsSnapshot> {
        let client = self.active_client()?;
        let mut view = client
            .labels()
            .view()
            .await
            .map_err(|e| AppError::Gateway(format!("failed reading chat labels: {e}")))?;
        if matches!(view.sync_state, ChatLabelsSyncState::Uninitialized)
            && let Ok(rebuilt) = client.labels().rebuild().await
        {
            view = rebuilt.view;
        }
        let synced = matches!(view.sync_state, ChatLabelsSyncState::Synced { .. });
        let mut by_label: HashMap<String, Vec<String>> = HashMap::new();
        for m in view.memberships {
            by_label
                .entry(m.label_id)
                .or_default()
                .push(m.chat_jid.to_string());
        }
        let labels = view
            .labels
            .into_iter()
            .map(|l| {
                let mut chat_jids = by_label.remove(&l.id).unwrap_or_default();
                chat_jids.sort();
                let chat_count = chat_jids.len();
                LabelInfo {
                    id: l.id,
                    name: l.name,
                    color: l.color,
                    predefined_id: l.predefined_id,
                    chat_count,
                    chat_jids,
                }
            })
            .collect();
        Ok(ChatLabelsSnapshot { synced, labels })
    }

    /// Creates, updates, or deletes a custom Business label definition.
    pub(super) async fn impl_manage_label(
        &self,
        action: &str,
        label_id: Option<&str>,
        name: Option<&str>,
        color: Option<i32>,
    ) -> AppResult<ActionResult> {
        match action.trim().to_ascii_lowercase().as_str() {
            "create" | "update" | "upsert" => self.upsert_label(label_id, name, color).await,
            "delete" | "remove" => self.delete_label(label_id).await,
            other => Err(AppError::Validation(format!(
                "unsupported label action '{other}': expected create, update, or delete"
            ))),
        }
    }

    async fn upsert_label(
        &self,
        label_id: Option<&str>,
        name: Option<&str>,
        color: Option<i32>,
    ) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let clean_name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                AppError::Validation("label name is required for create/update".to_string())
            })?;
        let resolved_id = match label_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => id.to_string(),
            None => {
                let view = client
                    .labels()
                    .view_all()
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed reading labels: {e}")))?;
                let max_num = view
                    .labels
                    .iter()
                    .filter_map(|l| l.id.parse::<u32>().ok())
                    .max()
                    .unwrap_or(0);
                max_num.saturating_add(1).to_string()
            }
        };
        let mut def = ChatLabel::new(resolved_id.clone(), clean_name.to_string());
        def.color = Some(color.unwrap_or(0));
        def.is_active = Some(true);
        client
            .labels()
            .write_label(&def)
            .await
            .map_err(|e| AppError::Gateway(format!("failed writing label: {e}")))?;
        Ok(ActionResult {
            success: true,
            message: format!("Saved label '{clean_name}' (id={resolved_id})"),
            id: Some(resolved_id),
        })
    }

    async fn delete_label(&self, label_id: Option<&str>) -> AppResult<ActionResult> {
        let client = self.active_client()?;
        let id = label_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AppError::Validation("label_id is required for delete".to_string()))?;
        client
            .labels()
            .delete_label(id)
            .await
            .map_err(|e| AppError::Gateway(format!("failed deleting label '{id}': {e}")))?;
        Ok(ActionResult {
            success: true,
            message: format!("Deleted label {id}"),
            id: Some(id.to_string()),
        })
    }

    /// Assigns or removes one or more Business labels on a specific chat.
    pub(super) async fn impl_set_chat_labels(
        &self,
        chat_jid: &str,
        action: &str,
        label_ids: &[String],
    ) -> AppResult<ActionResult> {
        if label_ids.is_empty() {
            return Err(AppError::Validation(
                "label_ids must contain at least one label ID".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm, parsed_jid) = self.parse_jid(chat_jid)?;
        let add = match action.trim().to_ascii_lowercase().as_str() {
            "add" | "assign" => true,
            "remove" | "unassign" => false,
            other => {
                return Err(AppError::Validation(format!(
                    "unsupported set_chat_labels action '{other}': expected add or remove"
                )));
            }
        };
        for raw_id in label_ids {
            let clean_id = raw_id.trim();
            if clean_id.is_empty() {
                continue;
            }
            if add {
                client
                    .labels()
                    .add_chat_label(clean_id, &parsed_jid)
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed adding label '{clean_id}': {e}"))
                    })?;
            } else {
                client
                    .labels()
                    .remove_chat_label(clean_id, &parsed_jid)
                    .await
                    .map_err(|e| {
                        AppError::Gateway(format!("failed removing label '{clean_id}': {e}"))
                    })?;
            }
        }
        Ok(ActionResult {
            success: true,
            message: format!(
                "{} {} label(s) on {norm}",
                if add { "Added" } else { "Removed" },
                label_ids.len()
            ),
            id: Some(norm),
        })
    }

    /// Reads recent posts from a WhatsApp Channel / Newsletter.
    pub(super) async fn impl_get_newsletter_messages(
        &self,
        newsletter_jid: &str,
        count: u32,
        before_server_id: Option<u64>,
    ) -> AppResult<Vec<NewsletterMessageSummary>> {
        let client = self.active_client()?;
        let (norm, jid) = self.parse_jid(newsletter_jid)?;
        if !norm.ends_with("@newsletter") {
            return Err(AppError::Validation(format!(
                "expected a @newsletter JID, got '{norm}'"
            )));
        }
        let clamped = count.clamp(1, 50);
        let posts = client
            .newsletter()
            .get_messages(jid, clamped, before_server_id)
            .await
            .map_err(|e| AppError::Gateway(format!("failed fetching newsletter messages: {e}")))?;

        let mut out = Vec::with_capacity(posts.len());
        for p in posts {
            let content = match p.message.as_ref().map(extract_message_payload) {
                Some(ExtractedEvent::Message(f)) => f.content,
                _ => String::new(),
            };
            let reaction_counts: Vec<(String, u64)> =
                p.reactions.into_iter().map(|r| (r.code, r.count)).collect();
            let ts = ts_to_opt(p.timestamp as i64).unwrap_or_else(Utc::now);
            out.push(NewsletterMessageSummary {
                server_id: p.server_id,
                message_id: p.message_id.map(|id| id.to_string()),
                timestamp: ts,
                message_type: format!("{:?}", p.message_type).to_ascii_lowercase(),
                content,
                reaction_counts,
            });
        }
        Ok(out)
    }
}
