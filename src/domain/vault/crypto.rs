//! Cryptographic primitives (`PBKDF2-HMAC-SHA256`, `AES-256-GCM`, `HMAC-SHA256`, `Zeroize`)
//! and RAII atomic private file output for portable vault bundles.

use std::io::Write;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use ring::aead::{AES_256_GCM, LessSafeKey, UnboundKey};
use ring::pbkdf2::{PBKDF2_HMAC_SHA256, derive as pbkdf2_derive};
use ring::rand::SystemRandom;
use sha2::{Digest, Sha256};

use crate::domain::security::{enforce_private_dir, enforce_private_file};
use crate::error::{AppError, AppResult};

type HmacSha256 = Hmac<Sha256>;

struct TempVaultFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempVaultFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempVaultFileGuard {
    fn drop(&mut self) {
        if self.armed {
            drop(std::fs::remove_file(&self.path));
        }
    }
}

pub(super) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

pub(super) fn hmac_sha256_hex(passphrase: &str, bytes: &[u8]) -> AppResult<String> {
    let mut mac = HmacSha256::new_from_slice(passphrase.as_bytes())
        .map_err(|e| AppError::Validation(format!("invalid vault passphrase: {e}")))?;
    mac.update(bytes);
    Ok(hex_encode(&mac.finalize().into_bytes()))
}

pub(super) fn derive_vault_key(
    passphrase: &str,
    salt: &[u8],
    iterations: u32,
) -> AppResult<LessSafeKey> {
    let nz = NonZeroU32::new(iterations)
        .ok_or_else(|| AppError::Validation("vault KDF iterations must be non-zero".to_string()))?;
    let mut key_bytes = [0u8; 32];
    pbkdf2_derive(
        PBKDF2_HMAC_SHA256,
        nz,
        salt,
        passphrase.as_bytes(),
        &mut key_bytes,
    );
    let unbound_res = UnboundKey::new(&AES_256_GCM, &key_bytes);
    zeroize::Zeroize::zeroize(&mut key_bytes);
    let unbound = unbound_res
        .map_err(|_| AppError::Validation("failed initializing AES-256-GCM key".to_string()))?;
    Ok(LessSafeKey::new(unbound))
}

pub(super) fn vault_v2_aad(exported_at: &DateTime<Utc>, payload_sha256: &str) -> String {
    format!(
        "whatsapp-mcp-rs:vault:v2:{}:{}",
        exported_at.to_rfc3339(),
        payload_sha256
    )
}

pub(super) fn write_atomic_private_vault(output_path: &Path, serialized: &[u8]) -> AppResult<()> {
    if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty())
        && !parent.exists()
    {
        enforce_private_dir(parent)?;
    }

    let file_name = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            AppError::Validation(format!(
                "invalid vault output file path '{}'",
                output_path.display()
            ))
        })?;
    let parent_dir = output_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let rand_suffix: [u8; 8] = ring::rand::generate(&SystemRandom::new())
        .map_err(|_| AppError::Storage("CSPRNG failure generating temp vault suffix".to_string()))?
        .expose();
    let tmp_path = parent_dir.join(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        hex_encode(&rand_suffix)
    ));
    let mut guard = TempVaultFileGuard::new(tmp_path.clone());

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path)?;
    file.write_all(serialized)?;
    file.sync_all()?;
    drop(file);

    enforce_private_file(&tmp_path)?;
    std::fs::rename(&tmp_path, output_path)?;
    guard.disarm();
    enforce_private_file(output_path)
}
