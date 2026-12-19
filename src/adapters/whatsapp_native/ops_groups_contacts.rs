use chrono::Utc;
use whatsapp_rust::features::{
    CatalogOptions, CollectionOptions, PreviousDescription, ProfilePictureRequest,
    ProfilePictureTarget,
};
use whatsapp_rust::prelude::Jid;
use whatsapp_rust::wacore::iq::contacts::{ProfilePictureLookup, ProfilePictureType};
use whatsapp_rust::wacore::iq::groups::{
    GroupCreateOptions, GroupDescription, GroupParticipantOptions, GroupSubject, ParticipantType,
};

use super::NativeWhatsAppAdapter;
use super::events::ts_to_opt;
use crate::domain::browser::open_browser_window;
use crate::domain::jid::extract_phone;
use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, GroupDetails, GroupMembershipRequestInfo,
    GroupParticipantInfo, NewsletterSummary, NumberCheckResult, ProfilePictureInfo, RelinkStatus,
};
use crate::domain::updater::{UpdateApplyResult, UpdateStatus};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::{UpsertChat, UpsertContact};

impl NativeWhatsAppAdapter {
    pub(super) async fn impl_get_group_info(&self, group_jid: &str) -> AppResult<GroupDetails> {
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

    pub(super) async fn impl_create_group(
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

    pub(super) async fn impl_update_group_subject(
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

    pub(super) async fn impl_update_group_description(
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

    pub(super) async fn impl_manage_group_participants(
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

    pub(super) async fn impl_get_group_invite_link(
        &self,
        group_jid: &str,
        reset: bool,
    ) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_get_group_membership_requests(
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

    pub(super) async fn impl_leave_group(&self, group_jid: &str) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_save_contact(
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

    pub(super) async fn impl_remove_contact(&self, jid: &str) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_list_blocked_contacts(&self) -> AppResult<Vec<BlockedContactInfo>> {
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

    pub(super) async fn impl_set_contact_blocked(
        &self,
        jid: &str,
        blocked: bool,
    ) -> AppResult<ActionResult> {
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

    pub(super) async fn impl_get_profile_picture(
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

    pub(super) async fn impl_update_profile(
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

    pub(super) async fn impl_list_newsletters(&self) -> AppResult<Vec<NewsletterSummary>> {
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

    pub(super) async fn impl_manage_newsletter(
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

    pub(super) async fn impl_get_business_catalog(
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

    pub(super) async fn impl_get_business_collections(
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

    pub(super) async fn impl_get_business_order(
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

    pub(super) async fn impl_check_numbers(
        &self,
        phones: &[String],
    ) -> AppResult<Vec<NumberCheckResult>> {
        if phones.is_empty() || phones.len() > 50 {
            return Err(AppError::Validation(
                "phones must contain between 1 and 50 phone numbers or JIDs".to_string(),
            ));
        }
        let client = self.active_client()?;
        let mut parsed_pairs = Vec::with_capacity(phones.len());
        for raw in phones {
            let (norm, jid) = self.parse_jid(raw)?;
            if !jid.is_pn() && !jid.is_lid() {
                return Err(AppError::Validation(format!(
                    "unsupported JID '{norm}' for check_numbers (expected phone number or @lid)"
                )));
            }
            parsed_pairs.push((raw.trim().to_string(), jid));
        }
        let jids: Vec<Jid> = parsed_pairs.iter().map(|(_, j)| j.clone()).collect();
        let checked =
            client.contacts().is_on_whatsapp(&jids).await.map_err(|e| {
                AppError::Gateway(format!("failed checking numbers on WhatsApp: {e}"))
            })?;

        let mut discovered_lids: Vec<(String, String)> = Vec::new();
        let mut results = Vec::with_capacity(checked.len());
        for (idx, item) in checked.into_iter().enumerate() {
            let input = parsed_pairs
                .get(idx)
                .map(|(raw, _)| raw.clone())
                .unwrap_or_else(|| item.jid.to_string());
            let jid_str = item.jid.to_non_ad().to_string();
            let lid_str = item.lid.map(|l| l.to_non_ad().to_string());
            if let Some(ref lid) = lid_str
                && lid.ends_with("@lid")
                && jid_str.ends_with("@s.whatsapp.net")
            {
                discovered_lids.push((lid.clone(), jid_str.clone()));
            }
            results.push(NumberCheckResult {
                input,
                jid: jid_str,
                lid: lid_str,
                is_registered: item.is_registered,
                is_business: item.is_business,
            });
        }
        if !discovered_lids.is_empty() {
            let _ = self.store.upsert_lid_mappings_batch(&discovered_lids);
        }
        Ok(results)
    }

    pub(super) async fn impl_trigger_relink(
        &self,
        wait_seconds: u64,
        open_browser: bool,
    ) -> AppResult<RelinkStatus> {
        let next = self.relink_tx.borrow().saturating_add(1);
        let _ = self.relink_tx.send(next);

        let wait_cap = wait_seconds.min(180);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait_cap);
        let mut opened = false;
        let mut last_qr_url: Option<String> = None;

        loop {
            let snap = self.health.snapshot();
            if snap.status == crate::domain::protocol::ConnectionStatus::Connected {
                return Ok(RelinkStatus {
                    status: "connected".to_string(),
                    qr_url: None,
                    connected_jid: snap.connected_jid,
                    message: "WhatsApp session re-linked and connected.".to_string(),
                });
            }
            if let Some(token) = self.pairing.current_token() {
                let url = format!(
                    "{}/qr?token={token}",
                    self.config.local_browser_base_url().trim_end_matches('/')
                );
                if open_browser && !opened {
                    let _ = open_browser_window(
                        &url,
                        380,
                        520,
                        self.config.browser,
                        self.config.browser_bin.as_deref(),
                    );
                    opened = true;
                }
                last_qr_url = Some(url);
                if wait_cap == 0 {
                    break;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }

        let snap = self.health.snapshot();
        Ok(RelinkStatus {
            status: if snap.status == crate::domain::protocol::ConnectionStatus::Connected {
                "connected".to_string()
            } else {
                "awaiting_qr".to_string()
            },
            qr_url: last_qr_url,
            connected_jid: snap.connected_jid,
            message: "In-process relink triggered (session.db* cleared; messages.db preserved). Scan the QR code to finish pairing.".to_string(),
        })
    }

    pub(super) async fn impl_check_update(&self, background: bool) -> AppResult<UpdateStatus> {
        if background {
            Ok(self.updater.trigger_background_check())
        } else {
            self.updater.check_and_stage_now().await
        }
    }

    pub(super) async fn impl_apply_update(
        &self,
        confirm_restart: bool,
    ) -> AppResult<UpdateApplyResult> {
        let tx = match self.shutdown_tx.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        self.updater
            .apply_staged(confirm_restart, None, tx.as_ref())
    }
}
