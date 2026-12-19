//! Portable, integrity-verified (`SHA-256` + optional `HMAC-SHA256`) vault export and idempotent merge.

use std::path::Path;

use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::domain::security::{constant_time_eq, enforce_private_dir, enforce_private_file};
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::{SqliteMessageStore, VaultPayload};

type HmacSha256 = Hmac<Sha256>;

const VAULT_SCHEMA_VERSION: u32 = 1;

/// On-disk portable vault bundle with mandatory SHA-256 digest and optional HMAC-SHA256 authentication tag.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultBundle {
    pub schema_version: u32,
    pub exported_at: DateTime<Utc>,
    pub payload_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_hmac_sha256: Option<String>,
    pub payload: VaultPayload,
}

/// Summary printed after `vault export`.
#[derive(Debug, Clone, Serialize)]
pub struct VaultExportReport {
    pub output_path: String,
    pub chats: usize,
    pub messages: usize,
    pub contacts: usize,
    pub lid_mappings: usize,
    pub authenticated: bool,
    pub payload_sha256: String,
}

/// Summary printed after `vault merge`.
#[derive(Debug, Clone, Serialize)]
pub struct VaultMergeReport {
    pub input_path: String,
    pub chats_merged: usize,
    pub messages_merged: usize,
    pub contacts_merged: usize,
    pub lid_mappings_merged: usize,
    pub verified_hmac: bool,
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

fn hmac_sha256_hex(passphrase: &str, bytes: &[u8]) -> AppResult<String> {
    let mut mac = HmacSha256::new_from_slice(passphrase.as_bytes())
        .map_err(|e| AppError::Validation(format!("invalid vault passphrase: {e}")))?;
    mac.update(bytes);
    Ok(hex_encode(&mac.finalize().into_bytes()))
}

/// Exports the SQLite message store into an atomic, `0600`-permission portable vault bundle.
pub fn export_vault(
    store: &SqliteMessageStore,
    output_path: &Path,
    passphrase: Option<&str>,
) -> AppResult<VaultExportReport> {
    let payload = store.export_vault_payload()?;
    let canonical_bytes = serde_json::to_vec(&payload)
        .map_err(|e| AppError::Storage(format!("failed serializing vault payload: {e}")))?;
    let payload_sha256 = sha256_hex(&canonical_bytes);
    let clean_pass = passphrase.map(str::trim).filter(|s| !s.is_empty());
    let payload_hmac_sha256 = match clean_pass {
        Some(secret) => Some(hmac_sha256_hex(secret, &canonical_bytes)?),
        None => None,
    };

    let bundle = VaultBundle {
        schema_version: VAULT_SCHEMA_VERSION,
        exported_at: Utc::now(),
        payload_sha256: payload_sha256.clone(),
        payload_hmac_sha256: payload_hmac_sha256.clone(),
        payload,
    };

    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        enforce_private_dir(parent)?;
    }

    let tmp_path = output_path.with_extension("wmv.tmp");
    let serialized = serde_json::to_vec_pretty(&bundle)
        .map_err(|e| AppError::Storage(format!("failed serializing vault bundle: {e}")))?;
    std::fs::write(&tmp_path, serialized)?;
    enforce_private_file(&tmp_path)?;
    std::fs::rename(&tmp_path, output_path)?;
    enforce_private_file(output_path)?;

    Ok(VaultExportReport {
        output_path: output_path.display().to_string(),
        chats: bundle.payload.chats.len(),
        messages: bundle.payload.messages.len(),
        contacts: bundle.payload.contacts.len(),
        lid_mappings: bundle.payload.lid_mappings.len(),
        authenticated: payload_hmac_sha256.is_some(),
        payload_sha256,
    })
}

/// Verifies integrity (and optional HMAC passphrase) and idempotently merges a vault bundle into `store`.
pub fn merge_vault(
    store: &SqliteMessageStore,
    input_path: &Path,
    passphrase: Option<&str>,
) -> AppResult<VaultMergeReport> {
    let raw = std::fs::read(input_path).map_err(|e| {
        AppError::NotFound(format!(
            "cannot read vault bundle '{}': {e}",
            input_path.display()
        ))
    })?;
    let bundle: VaultBundle = serde_json::from_slice(&raw)
        .map_err(|e| AppError::Validation(format!("invalid vault bundle format: {e}")))?;

    if bundle.schema_version != VAULT_SCHEMA_VERSION {
        return Err(AppError::Validation(format!(
            "unsupported vault schema version {} (expected {VAULT_SCHEMA_VERSION})",
            bundle.schema_version
        )));
    }

    let canonical_bytes = serde_json::to_vec(&bundle.payload)
        .map_err(|e| AppError::Storage(format!("failed hashing vault payload: {e}")))?;
    let computed_sha = sha256_hex(&canonical_bytes);
    if !constant_time_eq(&bundle.payload_sha256, &computed_sha) {
        return Err(AppError::Validation(
            "vault integrity check failed: SHA-256 mismatch (file tampered or corrupted)"
                .to_string(),
        ));
    }

    let clean_pass = passphrase.map(str::trim).filter(|s| !s.is_empty());
    let verified_hmac = match (bundle.payload_hmac_sha256.as_deref(), clean_pass) {
        (Some(expected_hmac), Some(secret)) => {
            let computed = hmac_sha256_hex(secret, &canonical_bytes)?;
            if !constant_time_eq(expected_hmac, &computed) {
                return Err(AppError::Validation(
                    "vault HMAC authentication failed: wrong passphrase or tampered bundle"
                        .to_string(),
                ));
            }
            true
        }
        (Some(_), None) => {
            return Err(AppError::Validation(
                "vault bundle is HMAC-authenticated; pass --passphrase or set WA_VAULT_PASSPHRASE to verify and merge".to_string(),
            ));
        }
        (None, Some(_)) => {
            return Err(AppError::Validation(
                "passphrase was supplied, but this vault bundle has no HMAC tag".to_string(),
            ));
        }
        (None, None) => false,
    };

    let (chats_merged, messages_merged, contacts_merged, lid_mappings_merged) =
        store.merge_vault_payload(&bundle.payload)?;

    Ok(VaultMergeReport {
        input_path: input_path.display().to_string(),
        chats_merged,
        messages_merged,
        contacts_merged,
        lid_mappings_merged,
        verified_hmac,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::sqlite::{UpsertChat, UpsertContact, UpsertMessage};

    #[test]
    fn export_and_idempotent_merge_preserve_all_records_and_enforce_hmac() {
        let dir = tempfile::tempdir().unwrap();
        let src = SqliteMessageStore::open(&dir.path().join("src.db")).unwrap();
        let now = Utc::now();

        src.upsert_lid_mapping("132199647035457@lid", "56944423580@s.whatsapp.net")
            .unwrap();
        src.upsert_contact(UpsertContact {
            jid: "56944423580@s.whatsapp.net",
            phone: "56944423580",
            push_name: Some("Jose"),
            full_name: Some("Jose Simo"),
        })
        .unwrap();
        src.upsert_chat(UpsertChat {
            jid: "56944423580@s.whatsapp.net",
            name: Some("Jose Simo"),
            last_message_time: Some(now),
        })
        .unwrap();
        src.upsert_chat(UpsertChat {
            jid: "56999990000@s.whatsapp.net",
            name: Some("Empty Chat"),
            last_message_time: None,
        })
        .unwrap();
        src.upsert_message(&UpsertMessage {
            id: "v-msg-1".to_string(),
            chat_jid: "56944423580@s.whatsapp.net".to_string(),
            chat_name: Some("Jose Simo".to_string()),
            sender: "56944423580@s.whatsapp.net".to_string(),
            content: "Backup portable verification message".to_string(),
            timestamp: now,
            is_from_me: false,
            media_type: None,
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
        })
        .unwrap();

        let bundle_path = dir.path().join("backup.wmv");
        let exp = export_vault(&src, &bundle_path, Some("my-secret-passphrase")).unwrap();
        assert_eq!(exp.chats, 2);
        assert_eq!(exp.messages, 1);
        assert_eq!(exp.contacts, 1);
        assert_eq!(exp.lid_mappings, 1);
        assert!(exp.authenticated);

        let dst = SqliteMessageStore::open(&dir.path().join("dst.db")).unwrap();
        dst.upsert_chat(UpsertChat {
            jid: "56999990000@s.whatsapp.net",
            name: Some("Empty Chat"),
            last_message_time: None,
        })
        .unwrap();
        // Wrong passphrase must fail closed
        assert!(merge_vault(&dst, &bundle_path, Some("wrong")).is_err());
        // Missing passphrase on authenticated bundle must fail closed with accurate CLI flag hint
        let missing_pass_err = merge_vault(&dst, &bundle_path, None).unwrap_err();
        assert!(missing_pass_err.to_string().contains("--passphrase"));

        // Valid passphrase merges cleanly and preserves NULL last_message_time on empty chats
        let m1 = merge_vault(&dst, &bundle_path, Some("my-secret-passphrase")).unwrap();
        assert!(m1.verified_hmac);
        assert_eq!(m1.messages_merged, 1);
        assert_eq!(dst.stats().unwrap().messages, 1);
        assert!(
            dst.get_chat("56999990000@s.whatsapp.net", false)
                .unwrap()
                .unwrap()
                .last_message_time
                .is_none(),
            "empty chat must preserve NULL last_message_time instead of becoming 1970-01-01"
        );

        // Second merge is idempotent (no duplicate messages)
        let m2 = merge_vault(&dst, &bundle_path, Some("my-secret-passphrase")).unwrap();
        assert_eq!(m2.messages_merged, 1);
        assert_eq!(dst.stats().unwrap().messages, 1);

        // Tampered file fails SHA-256 check
        let tampered = std::fs::read_to_string(&bundle_path)
            .unwrap()
            .replace("Backup portable verification", "TAMPERED");
        std::fs::write(&bundle_path, tampered).unwrap();
        assert!(merge_vault(&dst, &bundle_path, Some("my-secret-passphrase")).is_err());
    }
}
