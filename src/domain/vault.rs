//! Portable vault export and idempotent merge with mandatory `SHA-256`, optional `HMAC-SHA256` (`v1`),
//! and authenticated `PBKDF2-HMAC-SHA256` + `AES-256-GCM` encryption at rest (`v2`).

mod crypto;

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use chrono::{DateTime, Utc};
use ring::aead::{Aad, Nonce};
use ring::rand::SystemRandom;
use serde::{Deserialize, Serialize};

use crate::domain::security::constant_time_eq;
use crate::error::{AppError, AppResult};
use crate::storage::sqlite::{SqliteMessageStore, VaultPayload};

use self::crypto::{
    derive_vault_key, hmac_sha256_hex, sha256_hex, vault_v2_aad, write_atomic_private_vault,
};

const VAULT_SCHEMA_V1: u32 = 1;
const VAULT_SCHEMA_V2_ENCRYPTED: u32 = 2;
const VAULT_PBKDF2_ITERATIONS: u32 = 600_000;
const MAX_VAULT_PBKDF2_ITERATIONS: u32 = 2_000_000;
const MIN_VAULT_PBKDF2_ITERATIONS: u32 = 100_000;
const MAX_VAULT_BUNDLE_BYTES: u64 = 512 * 1024 * 1024;

/// Schema v1 on-disk portable vault bundle with mandatory SHA-256 digest and optional HMAC-SHA256 tag.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultBundle {
    pub schema_version: u32,
    pub exported_at: DateTime<Utc>,
    pub payload_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_hmac_sha256: Option<String>,
    pub payload: VaultPayload,
}

/// Schema v2 on-disk encrypted portable vault bundle sealed with `PBKDF2-HMAC-SHA256` and `AES-256-GCM`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedVaultBundle {
    pub schema_version: u32,
    pub exported_at: DateTime<Utc>,
    pub kdf: String,
    pub kdf_iterations: u32,
    pub salt_b64: String,
    pub cipher: String,
    pub nonce_b64: String,
    pub payload_sha256: String,
    pub ciphertext_b64: String,
}

#[derive(Deserialize)]
struct VaultVersionHeader {
    schema_version: u32,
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
    #[serde(default)]
    pub encrypted: bool,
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
    #[serde(default)]
    pub decrypted: bool,
}

fn seal_encrypted_v2_bundle(
    secret: &str,
    canonical_bytes: Vec<u8>,
    exported_at: DateTime<Utc>,
    payload_sha256: &str,
) -> AppResult<Vec<u8>> {
    let rng = SystemRandom::new();
    let salt: [u8; 16] = ring::rand::generate(&rng)
        .map_err(|_| AppError::Storage("CSPRNG failure generating vault salt".to_string()))?
        .expose();
    let nonce_bytes: [u8; 12] = ring::rand::generate(&rng)
        .map_err(|_| AppError::Storage("CSPRNG failure generating vault nonce".to_string()))?
        .expose();

    let key = derive_vault_key(secret, &salt, VAULT_PBKDF2_ITERATIONS)?;
    let aad_str = vault_v2_aad(&exported_at, payload_sha256);
    let mut in_out = canonical_bytes;
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::from(aad_str.as_bytes()),
        &mut in_out,
    )
    .map_err(|_| AppError::Storage("AES-256-GCM vault encryption failed".to_string()))?;

    let enc_bundle = EncryptedVaultBundle {
        schema_version: VAULT_SCHEMA_V2_ENCRYPTED,
        exported_at,
        kdf: "pbkdf2-hmac-sha256".to_string(),
        kdf_iterations: VAULT_PBKDF2_ITERATIONS,
        salt_b64: B64.encode(salt),
        cipher: "aes-256-gcm".to_string(),
        nonce_b64: B64.encode(nonce_bytes),
        payload_sha256: payload_sha256.to_string(),
        ciphertext_b64: B64.encode(in_out),
    };
    serde_json::to_vec_pretty(&enc_bundle)
        .map_err(|e| AppError::Storage(format!("failed serializing encrypted vault: {e}")))
}

fn serialize_v1_bundle(
    payload: VaultPayload,
    canonical_bytes: &[u8],
    clean_pass: Option<&str>,
    exported_at: DateTime<Utc>,
    payload_sha256: &str,
) -> AppResult<Vec<u8>> {
    let payload_hmac_sha256 = match clean_pass {
        Some(secret) => Some(hmac_sha256_hex(secret, canonical_bytes)?),
        None => None,
    };
    let bundle = VaultBundle {
        schema_version: VAULT_SCHEMA_V1,
        exported_at,
        payload_sha256: payload_sha256.to_string(),
        payload_hmac_sha256,
        payload,
    };
    serde_json::to_vec_pretty(&bundle)
        .map_err(|e| AppError::Storage(format!("failed serializing vault bundle: {e}")))
}

/// Exports the SQLite message store into an atomic, `0600`-permission portable vault bundle (`v1`).
pub fn export_vault(
    store: &SqliteMessageStore,
    output_path: &Path,
    passphrase: Option<&str>,
) -> AppResult<VaultExportReport> {
    export_vault_with_options(store, output_path, passphrase, false)
}

/// Exports the SQLite message store into an atomic, `0600`-permission portable vault bundle,
/// optionally encrypting the payload at rest with `PBKDF2-HMAC-SHA256` + `AES-256-GCM` (`v2`).
pub fn export_vault_with_options(
    store: &SqliteMessageStore,
    output_path: &Path,
    passphrase: Option<&str>,
    encrypt: bool,
) -> AppResult<VaultExportReport> {
    let clean_pass = passphrase.map(str::trim).filter(|s| !s.is_empty());
    if encrypt && clean_pass.is_none() {
        return Err(AppError::Validation(
            "encrypted vault export (--encrypt) requires a non-empty --passphrase or WA_VAULT_PASSPHRASE".to_string(),
        ));
    }

    let payload = store.export_vault_payload()?;
    let chats = payload.chats.len();
    let messages = payload.messages.len();
    let contacts = payload.contacts.len();
    let lid_mappings = payload.lid_mappings.len();

    let canonical_bytes = serde_json::to_vec(&payload)
        .map_err(|e| AppError::Storage(format!("failed serializing vault payload: {e}")))?;
    let payload_sha256 = sha256_hex(&canonical_bytes);
    let exported_at = Utc::now();

    let serialized = if encrypt {
        let secret = clean_pass.ok_or_else(|| {
            AppError::Validation("encrypted vault export requires passphrase".to_string())
        })?;
        seal_encrypted_v2_bundle(secret, canonical_bytes, exported_at, &payload_sha256)?
    } else {
        serialize_v1_bundle(
            payload,
            &canonical_bytes,
            clean_pass,
            exported_at,
            &payload_sha256,
        )?
    };

    write_atomic_private_vault(output_path, &serialized)?;

    Ok(VaultExportReport {
        output_path: output_path.display().to_string(),
        chats,
        messages,
        contacts,
        lid_mappings,
        authenticated: clean_pass.is_some(),
        encrypted: encrypt,
        payload_sha256,
    })
}

fn verify_and_extract_v1_payload(
    raw: &[u8],
    clean_pass: Option<&str>,
) -> AppResult<(VaultPayload, bool)> {
    let bundle: VaultBundle = serde_json::from_slice(raw)
        .map_err(|e| AppError::Validation(format!("invalid v1 vault bundle: {e}")))?;
    let canonical_bytes = serde_json::to_vec(&bundle.payload)
        .map_err(|e| AppError::Storage(format!("failed hashing vault payload: {e}")))?;
    let computed_sha = sha256_hex(&canonical_bytes);
    if !constant_time_eq(&bundle.payload_sha256, &computed_sha) {
        return Err(AppError::Validation(
            "vault integrity check failed: SHA-256 mismatch (file tampered or corrupted)"
                .to_string(),
        ));
    }
    let hmac_ok = match (bundle.payload_hmac_sha256.as_deref(), clean_pass) {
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
    Ok((bundle.payload, hmac_ok))
}

fn decrypt_and_verify_v2_payload(raw: &[u8], clean_pass: Option<&str>) -> AppResult<VaultPayload> {
    let enc: EncryptedVaultBundle = serde_json::from_slice(raw)
        .map_err(|e| AppError::Validation(format!("invalid encrypted v2 vault bundle: {e}")))?;
    let secret = clean_pass.ok_or_else(|| {
        AppError::Validation(
            "vault bundle is AES-256-GCM encrypted; pass --passphrase or set WA_VAULT_PASSPHRASE to decrypt and merge".to_string(),
        )
    })?;
    if enc.kdf != "pbkdf2-hmac-sha256" || enc.cipher != "aes-256-gcm" {
        return Err(AppError::Validation(format!(
            "unsupported encrypted vault suite ({} / {})",
            enc.kdf, enc.cipher
        )));
    }
    if !(MIN_VAULT_PBKDF2_ITERATIONS..=MAX_VAULT_PBKDF2_ITERATIONS).contains(&enc.kdf_iterations) {
        return Err(AppError::Validation(format!(
            "vault KDF iterations {} outside safe bounds ({MIN_VAULT_PBKDF2_ITERATIONS}..={MAX_VAULT_PBKDF2_ITERATIONS})",
            enc.kdf_iterations
        )));
    }
    let salt = B64
        .decode(&enc.salt_b64)
        .map_err(|e| AppError::Validation(format!("invalid vault salt base64: {e}")))?;
    if salt.len() < 16 {
        return Err(AppError::Validation(
            "vault salt shorter than 16 bytes".to_string(),
        ));
    }
    let nonce_vec = B64
        .decode(&enc.nonce_b64)
        .map_err(|e| AppError::Validation(format!("invalid vault nonce base64: {e}")))?;
    let nonce_bytes: [u8; 12] = nonce_vec
        .try_into()
        .map_err(|_| AppError::Validation("vault nonce must be 12 bytes".to_string()))?;
    let mut buffer = B64
        .decode(&enc.ciphertext_b64)
        .map_err(|e| AppError::Validation(format!("invalid vault ciphertext base64: {e}")))?;

    let result = (|| -> AppResult<VaultPayload> {
        let key = derive_vault_key(secret, &salt, enc.kdf_iterations)?;
        let aad_str = vault_v2_aad(&enc.exported_at, &enc.payload_sha256);
        let plaintext = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(aad_str.as_bytes()),
                &mut buffer,
            )
            .map_err(|_| {
                AppError::Validation(
                    "vault decryption failed: wrong passphrase or tampered ciphertext".to_string(),
                )
            })?;

        let computed_sha = sha256_hex(plaintext);
        if !constant_time_eq(&enc.payload_sha256, &computed_sha) {
            return Err(AppError::Validation(
                "decrypted vault SHA-256 mismatch".to_string(),
            ));
        }
        serde_json::from_slice(plaintext)
            .map_err(|e| AppError::Validation(format!("invalid decrypted payload: {e}")))
    })();
    zeroize::Zeroize::zeroize(&mut buffer);
    result
}

/// Verifies integrity (and optional HMAC or AES-256-GCM passphrase) and idempotently merges a vault bundle into `store`.
pub fn merge_vault(
    store: &SqliteMessageStore,
    input_path: &Path,
    passphrase: Option<&str>,
) -> AppResult<VaultMergeReport> {
    let meta = std::fs::metadata(input_path).map_err(|e| {
        AppError::NotFound(format!(
            "cannot read vault bundle '{}': {e}",
            input_path.display()
        ))
    })?;
    if meta.len() > MAX_VAULT_BUNDLE_BYTES {
        return Err(AppError::Validation(format!(
            "vault bundle '{}' ({} bytes) exceeds maximum allowed size ({MAX_VAULT_BUNDLE_BYTES} bytes)",
            input_path.display(),
            meta.len()
        )));
    }
    let raw = std::fs::read(input_path).map_err(|e| {
        AppError::NotFound(format!(
            "cannot read vault bundle '{}': {e}",
            input_path.display()
        ))
    })?;
    let header: VaultVersionHeader = serde_json::from_slice(&raw)
        .map_err(|e| AppError::Validation(format!("invalid vault bundle format: {e}")))?;

    let clean_pass = passphrase.map(str::trim).filter(|s| !s.is_empty());

    let (payload, verified_hmac, decrypted) = match header.schema_version {
        VAULT_SCHEMA_V1 => {
            let (decoded, hmac_ok) = verify_and_extract_v1_payload(&raw, clean_pass)?;
            (decoded, hmac_ok, false)
        }
        VAULT_SCHEMA_V2_ENCRYPTED => {
            let decoded = decrypt_and_verify_v2_payload(&raw, clean_pass)?;
            (decoded, true, true)
        }
        other => {
            return Err(AppError::Validation(format!(
                "unsupported vault schema version {other} (expected {VAULT_SCHEMA_V1} or {VAULT_SCHEMA_V2_ENCRYPTED})"
            )));
        }
    };

    let (chats_merged, messages_merged, contacts_merged, lid_mappings_merged) =
        store.merge_vault_payload(&payload)?;

    Ok(VaultMergeReport {
        input_path: input_path.display().to_string(),
        chats_merged,
        messages_merged,
        contacts_merged,
        lid_mappings_merged,
        verified_hmac,
        decrypted,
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
        let pass = format!("vault-pass-{}", uuid::Uuid::new_v4());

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
            sticker_audio: None,
        })
        .unwrap();

        let bundle_path = dir.path().join("backup.wmv");
        let exp = export_vault(&src, &bundle_path, Some(&pass)).unwrap();
        assert_eq!(exp.chats, 2);
        assert_eq!(exp.messages, 1);
        assert_eq!(exp.contacts, 1);
        assert_eq!(exp.lid_mappings, 1);
        assert!(exp.authenticated);
        assert!(!exp.encrypted);

        let dst = SqliteMessageStore::open(&dir.path().join("dst.db")).unwrap();
        dst.upsert_chat(UpsertChat {
            jid: "56999990000@s.whatsapp.net",
            name: Some("Empty Chat"),
            last_message_time: None,
        })
        .unwrap();
        let wrong_pass = format!("wrong-{}", uuid::Uuid::new_v4());
        assert!(merge_vault(&dst, &bundle_path, Some(&wrong_pass)).is_err());
        let missing_pass_err = merge_vault(&dst, &bundle_path, None).unwrap_err();
        assert!(missing_pass_err.to_string().contains("--passphrase"));

        let m1 = merge_vault(&dst, &bundle_path, Some(&pass)).unwrap();
        assert!(m1.verified_hmac);
        assert!(!m1.decrypted);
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

        let m2 = merge_vault(&dst, &bundle_path, Some(&pass)).unwrap();
        assert_eq!(m2.messages_merged, 1);
        assert_eq!(dst.stats().unwrap().messages, 1);

        let tampered = std::fs::read_to_string(&bundle_path)
            .unwrap()
            .replace("Backup portable verification", "TAMPERED");
        std::fs::write(&bundle_path, tampered).unwrap();
        assert!(merge_vault(&dst, &bundle_path, Some(&pass)).is_err());
    }

    #[test]
    fn encrypted_v2_vault_hides_plaintext_on_disk_and_enforces_aead_authentication() {
        let dir = tempfile::tempdir().unwrap();
        let src = SqliteMessageStore::open(&dir.path().join("src_enc.db")).unwrap();
        let now = Utc::now();
        let vault_key = format!("vault-key-{}", uuid::Uuid::new_v4());
        let wrong_key = format!("wrong-key-{}", uuid::Uuid::new_v4());

        src.upsert_message(&UpsertMessage {
            id: "enc-msg-1".to_string(),
            chat_jid: "56911112222@s.whatsapp.net".to_string(),
            chat_name: Some("Confidencial".to_string()),
            sender: "56911112222@s.whatsapp.net".to_string(),
            content: "ULTRA_SECRET_VAULT_CONTENT_9942".to_string(),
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
            sticker_audio: None,
        })
        .unwrap();

        let enc_path = dir.path().join("backup_encrypted.wmv");
        assert!(export_vault_with_options(&src, &enc_path, None, true).is_err());

        let rep = export_vault_with_options(&src, &enc_path, Some(&vault_key), true).unwrap();
        assert!(rep.encrypted);
        assert!(rep.authenticated);
        assert_eq!(rep.messages, 1);

        let on_disk = std::fs::read_to_string(&enc_path).unwrap();
        assert!(!on_disk.contains("ULTRA_SECRET_VAULT_CONTENT_9942"));
        assert!(!on_disk.contains("Confidencial"));
        assert!(on_disk.contains("\"schema_version\": 2"));
        assert!(on_disk.contains("\"aes-256-gcm\""));

        let dst = SqliteMessageStore::open(&dir.path().join("dst_enc.db")).unwrap();
        assert!(merge_vault(&dst, &enc_path, None).is_err());
        assert!(merge_vault(&dst, &enc_path, Some(&wrong_key)).is_err());

        let merged = merge_vault(&dst, &enc_path, Some(&vault_key)).unwrap();
        assert!(merged.decrypted);
        assert!(merged.verified_hmac);
        assert_eq!(merged.messages_merged, 1);
        let stored = dst
            .get_message_by_id_and_chat("enc-msg-1", "56911112222@s.whatsapp.net")
            .unwrap()
            .unwrap();
        assert_eq!(stored.content, "ULTRA_SECRET_VAULT_CONTENT_9942");
    }

    #[test]
    fn export_vault_preserves_existing_parent_permissions_and_creates_missing_parent_privately() {
        let dir = tempfile::tempdir().unwrap();
        let src = SqliteMessageStore::open(&dir.path().join("src_perm.db")).unwrap();
        let pass = format!("vault-pass-{}", uuid::Uuid::new_v4());

        let shared_dir = dir.path().join("existing_shared");
        std::fs::create_dir_all(&shared_dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&shared_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let dotted_out = shared_dir.join("my.archive.2026.wmv");
        export_vault_with_options(&src, &dotted_out, Some(&pass), true).unwrap();
        assert!(dotted_out.is_file());

        let missing_sub = dir.path().join("created_private_sub");
        let nested_out = missing_sub.join("nested.wmv");
        export_vault(&src, &nested_out, None).unwrap();
        assert!(nested_out.is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let shared_mode = std::fs::metadata(&shared_dir).unwrap().permissions().mode() & 0o777;
            let dotted_mode = std::fs::metadata(&dotted_out).unwrap().permissions().mode() & 0o777;
            let sub_mode = std::fs::metadata(&missing_sub)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let nested_mode = std::fs::metadata(&nested_out).unwrap().permissions().mode() & 0o777;
            assert_eq!(shared_mode, 0o755);
            assert_eq!(dotted_mode, 0o600);
            assert_eq!(sub_mode, 0o700);
            assert_eq!(nested_mode, 0o600);
        }
    }
}
