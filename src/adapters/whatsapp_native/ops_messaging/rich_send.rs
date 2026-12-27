//! Outbound poll, location, and vCard contact card sending operations.

use chrono::Utc;
use tracing::warn;
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::adapters::whatsapp_native::NativeWhatsAppAdapter;
use crate::adapters::whatsapp_native::extractor::{
    escape_vcard_value, format_contact_card, format_location,
};
use crate::domain::models::SendResult;
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::{StoredPoll, UpsertMessage};

impl NativeWhatsAppAdapter {
    pub(in crate::adapters::whatsapp_native) async fn impl_send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult> {
        let q = question.trim();
        if q.is_empty() {
            return Err(AppError::Validation(
                "poll question must not be empty".to_string(),
            ));
        }
        let clean_options: Vec<String> = options
            .iter()
            .map(|o| o.trim().to_string())
            .filter(|o| !o.is_empty())
            .collect();
        if clean_options.len() < 2 || clean_options.len() > 12 {
            return Err(AppError::Validation(
                "poll options must contain between 2 and 12 non-empty choices".to_string(),
            ));
        }
        let count = selectable_count.clamp(1, clean_options.len() as u32);
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;

        let created = client
            .polls()
            .create(jid, q, &clean_options, count)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending poll: {e}")))?;

        let msg_id = created.send_result().message_id.to_string();
        if let Err(err) = self.store.upsert_poll(&StoredPoll {
            message_id: msg_id.clone(),
            chat_jid: norm_jid.clone(),
            creator_jid: created.creator().to_string(),
            question: q.to_string(),
            options: clean_options.clone(),
            message_secret: created.secret().as_bytes().to_vec(),
            selectable_count: count,
            timestamp: Utc::now(),
        }) {
            warn!(%err, message_id = %msg_id, "failed persisting sent poll metadata");
        }
        let summary = format!("[Encuesta] {q} ({})", clean_options.join(" | "));
        self.persist_sent_and_clear_unread(&rich_upsert_record(
            &msg_id,
            &norm_jid,
            self.own_sender_label(),
            summary,
            "poll",
        ))?;

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Poll sent to {recipient}"),
        })
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_send_location(
        &self,
        recipient: &str,
        latitude: f64,
        longitude: f64,
        name: Option<&str>,
        address: Option<&str>,
    ) -> AppResult<SendResult> {
        if !latitude.is_finite() || !(-90.0..=90.0).contains(&latitude) {
            return Err(AppError::Validation(
                "latitude must be a finite number between -90 and 90".to_string(),
            ));
        }
        if !longitude.is_finite() || !(-180.0..=180.0).contains(&longitude) {
            return Err(AppError::Validation(
                "longitude must be a finite number between -180 and 180".to_string(),
            ));
        }
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;

        let mut loc = wa::message::LocationMessage::default();
        loc.degrees_latitude = Some(latitude);
        loc.degrees_longitude = Some(longitude);
        loc.name = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        loc.address = address
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let summary = format_location(&loc);
        let mut proto_msg = wa::Message::default();
        proto_msg.location_message = MessageField::some(loc);
        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending location: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.persist_sent_and_clear_unread(&rich_upsert_record(
            &msg_id,
            &norm_jid,
            self.own_sender_label(),
            summary,
            "location",
        ))?;

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Location sent to {recipient}"),
        })
    }

    pub(in crate::adapters::whatsapp_native) async fn impl_send_contact(
        &self,
        recipient: &str,
        display_name: &str,
        phone_number: &str,
        organization: Option<&str>,
    ) -> AppResult<SendResult> {
        let (clean_name, vcard) = build_contact_vcard(display_name, phone_number, organization)?;
        let client = self.active_client()?;
        let (norm_jid, jid) = self.parse_send_jid(recipient)?;

        let mut contact_msg = wa::message::ContactMessage::default();
        contact_msg.display_name = Some(clean_name.clone());
        contact_msg.vcard = Some(vcard);

        let summary = format_contact_card(&contact_msg);
        let mut proto_msg = wa::Message::default();
        proto_msg.contact_message = MessageField::some(contact_msg);
        let res = client
            .send_message(jid, proto_msg)
            .await
            .map_err(|e| AppError::Gateway(format!("failed sending contact card: {e}")))?;

        let msg_id = res.message_id.to_string();
        self.persist_sent_and_clear_unread(&rich_upsert_record(
            &msg_id,
            &norm_jid,
            self.own_sender_label(),
            summary,
            "contact",
        ))?;

        Ok(SendResult {
            success: true,
            message_id: Some(msg_id),
            recipient: norm_jid,
            message: format!("Contact '{clean_name}' sent to {recipient}"),
        })
    }
}

fn build_contact_vcard(
    display_name: &str,
    phone_number: &str,
    organization: Option<&str>,
) -> AppResult<(String, String)> {
    let clean_name = display_name.trim().replace(['\r', '\n'], " ");
    if clean_name.is_empty() {
        return Err(AppError::Validation(
            "contact display_name must not be empty".to_string(),
        ));
    }
    let clean_phone = phone_number.trim().replace(['\r', '\n'], "");
    let digits: String = clean_phone.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 7 {
        return Err(AppError::Validation(format!(
            "invalid contact phone_number '{phone_number}'"
        )));
    }
    let formatted_phone = if clean_phone.starts_with('+') {
        clean_phone
    } else {
        format!("+{digits}")
    };
    let esc_name = escape_vcard_value(&clean_name);
    let mut vcard = format!("BEGIN:VCARD\nVERSION:3.0\nN:;{esc_name};;;\nFN:{esc_name}\n");
    if let Some(org) = organization
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| escape_vcard_value(&s.replace(['\r', '\n'], " ")))
    {
        vcard.push_str(&format!("ORG:{org};\n"));
    }
    vcard.push_str(&format!(
        "TEL;type=CELL;type=VOICE;waid={digits}:{formatted_phone}\nEND:VCARD"
    ));
    Ok((clean_name, vcard))
}

fn rich_upsert_record(
    msg_id: &str,
    norm_jid: &str,
    sender: String,
    content: String,
    media_type: &str,
) -> UpsertMessage {
    UpsertMessage {
        id: msg_id.to_string(),
        chat_jid: norm_jid.to_string(),
        chat_name: None,
        sender,
        content,
        timestamp: Utc::now(),
        is_from_me: true,
        media_type: Some(media_type.to_string()),
        filename: None,
        mime_type: None,
        quoted_message_id: None,
        is_edited: false,
        is_deleted: false,
        is_forwarded: false,
        direct_path: None,
        media_url: None,
        media_key: None,
        file_sha256: None,
        file_enc_sha256: None,
        file_length: None,
        sticker_audio: None,
    }
}
