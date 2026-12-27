//! Contacts, blocking, profile, newsletter, and business catalog operations for [`NativeWhatsAppAdapter`].

use tracing::warn;
use whatsapp_rust::features::{
    CatalogOptions, CollectionOptions, ProfilePictureRequest, ProfilePictureTarget,
};
use whatsapp_rust::prelude::Jid;
use whatsapp_rust::wacore::iq::contacts::{ProfilePictureLookup, ProfilePictureType};

use super::NativeWhatsAppAdapter;
use crate::domain::jid::extract_phone;
use crate::domain::models::{
    ActionResult, BlockedContactInfo, BusinessPayload, NewsletterSummary, NumberCheckResult,
    ProfilePictureInfo,
};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::UpsertContact;

impl NativeWhatsAppAdapter {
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
        if let Err(err) = self.store.upsert_contact(UpsertContact {
            jid: &norm,
            phone: &extract_phone(&norm),
            push_name: first_name,
            full_name,
        }) {
            warn!(jid = %norm, %err, "failed persisting saved contact");
        }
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
            drop(
                client
                    .profile()
                    .set_push_name(name)
                    .await
                    .map_err(|e| AppError::Gateway(format!("failed updating push name: {e}")))?,
            );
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
        if !discovered_lids.is_empty()
            && let Err(err) = self.store.upsert_lid_mappings_batch(&discovered_lids)
        {
            warn!(%err, "failed persisting discovered LID mappings");
        }
        Ok(results)
    }
}
