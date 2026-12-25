use std::sync::RwLock;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Sha384, Sha512};
use tokio::sync::watch;
use uuid::Uuid;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::domain::security::constant_time_eq;
use crate::error::{AppError, AppResult};

/// SQLite `app_metadata` key storing the active chat-lock secret-code verifier.
pub const CHAT_LOCK_META_KEY: &str = "chat_lock_secret_code";
/// Default temporary unlock TTL in seconds (6 minutes).
pub const DEFAULT_UNLOCK_TTL_SECS: u64 = 360;
/// Minimum allowed unlock TTL in seconds (3 minutes).
pub const MIN_UNLOCK_TTL_SECS: u64 = 180;
/// Maximum allowed unlock TTL in seconds (24 hours).
pub const MAX_UNLOCK_TTL_SECS: u64 = 86_400;
/// Brute-force lockout threshold and cooldown.
const MAX_FAILED_ATTEMPTS: u32 = 5;
const LOCKOUT_COOLDOWN_SECS: u64 = 60;
/// Upper bound on PBKDF2 iterations accepted from untrusted metadata to prevent CPU DoS.
const MAX_PBKDF2_ITERATIONS: u32 = 2_000_000;
/// Default PBKDF2-HMAC-SHA512 iterations for locally provisioned lock codes.
const LOCAL_PBKDF2_ITERATIONS: u32 = 120_000;

/// Stored PBKDF2 verifier for unlocking restricted/locked WhatsApp chats.
/// Never stores plaintext secret codes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSecretCode {
    pub source: String,
    pub algorithm: String,
    pub salt_b64: String,
    pub iterations: u32,
    pub key_len: usize,
    pub expected_b64: String,
    #[serde(default)]
    pub hide_locked_chats: bool,
}

impl StoredSecretCode {
    /// Extracts a PBKDF2 verifier from WhatsApp's `HistorySync.global_settings.chat_lock_settings`.
    pub fn from_wa_settings(settings: &wa::ChatLockSettings) -> Option<Self> {
        let up = settings.secret_code.as_option()?;
        let expected = up.transformed_data.as_deref()?;
        if expected.is_empty() {
            return None;
        }
        let algorithm = match up.transformer? {
            wa::user_password::Transformer::PBKDF2_HMAC_SHA512 => "pbkdf2_hmac_sha512",
            wa::user_password::Transformer::PBKDF2_HMAC_SHA384 => "pbkdf2_hmac_sha384",
            _ => return None,
        };

        let mut salt: Option<Vec<u8>> = None;
        let mut iterations: Option<u32> = None;
        for arg in &up.transformer_arg {
            let key = arg.key.as_deref().unwrap_or("").to_ascii_lowercase();
            let Some(val) = arg.value.as_option() else {
                continue;
            };
            if key.contains("salt") {
                if let Some(wa::user_password::transformer_arg::value::Value::AsBlob(b)) =
                    &val.value
                {
                    salt = Some(b.clone());
                }
            } else if key.contains("iter")
                && let Some(wa::user_password::transformer_arg::value::Value::AsUnsignedInteger(n)) =
                    &val.value
            {
                iterations = Some(*n);
            }
        }

        let salt_bytes = salt?;
        let iters = iterations
            .unwrap_or(100_000)
            .clamp(1, MAX_PBKDF2_ITERATIONS);
        Some(Self {
            source: "whatsapp_sync".to_string(),
            algorithm: algorithm.to_string(),
            salt_b64: B64.encode(salt_bytes),
            iterations: iters,
            key_len: expected.len(),
            expected_b64: B64.encode(expected),
            hide_locked_chats: settings.hide_locked_chats.unwrap_or(true),
        })
    }

    /// Creates a locally hashed PBKDF2-HMAC-SHA512 verifier for a user-supplied secret code.
    pub fn create_local(code: &str) -> AppResult<Self> {
        if code.is_empty() {
            return Err(AppError::Validation(
                "secret code must not be empty".to_string(),
            ));
        }
        let mut salt = [0u8; 32];
        salt[..16].copy_from_slice(Uuid::new_v4().as_bytes());
        salt[16..].copy_from_slice(Uuid::new_v4().as_bytes());
        let derived = pbkdf2_hmac_sha512(code.as_bytes(), &salt, LOCAL_PBKDF2_ITERATIONS, 64);
        Ok(Self {
            source: "local".to_string(),
            algorithm: "pbkdf2_hmac_sha512".to_string(),
            salt_b64: B64.encode(salt),
            iterations: LOCAL_PBKDF2_ITERATIONS,
            key_len: derived.len(),
            expected_b64: B64.encode(derived),
            hide_locked_chats: true,
        })
    }

    /// Verifies `candidate` against the stored PBKDF2 hash in constant time.
    pub fn verify(&self, candidate: &str) -> bool {
        if candidate.is_empty()
            || self.iterations == 0
            || self.iterations > MAX_PBKDF2_ITERATIONS
            || self.key_len == 0
            || self.key_len > 128
        {
            return false;
        }
        let Ok(salt) = B64.decode(&self.salt_b64) else {
            return false;
        };
        let Ok(expected) = B64.decode(&self.expected_b64) else {
            return false;
        };
        if expected.len() != self.key_len {
            return false;
        }

        let derived = match self.algorithm.as_str() {
            "pbkdf2_hmac_sha512" => {
                pbkdf2_hmac_sha512(candidate.as_bytes(), &salt, self.iterations, self.key_len)
            }
            "pbkdf2_hmac_sha384" => {
                pbkdf2_hmac_sha384(candidate.as_bytes(), &salt, self.iterations, self.key_len)
            }
            _ => return false,
        };
        constant_time_eq_bytes(&derived, &expected)
    }
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(av ^ bv);
    }
    diff == 0
}

fn pbkdf2_hmac_sha512(password: &[u8], salt: &[u8], iterations: u32, dk_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(dk_len);
    let mut block_idx: u32 = 1;
    while out.len() < dk_len {
        let mut mac = <Hmac<Sha512> as KeyInit>::new_from_slice(password)
            .expect("HMAC-SHA512 accepts any key size");
        mac.update(salt);
        mac.update(&block_idx.to_be_bytes());
        let mut u = mac.finalize().into_bytes();
        let mut t = u;
        for _ in 1..iterations {
            let mut next = <Hmac<Sha512> as KeyInit>::new_from_slice(password)
                .expect("HMAC-SHA512 accepts any key size");
            next.update(&u);
            u = next.finalize().into_bytes();
            for (tb, ub) in t.iter_mut().zip(u.iter()) {
                *tb ^= *ub;
            }
        }
        out.extend_from_slice(&t);
        block_idx = block_idx.saturating_add(1);
    }
    out.truncate(dk_len);
    out
}

fn pbkdf2_hmac_sha384(password: &[u8], salt: &[u8], iterations: u32, dk_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(dk_len);
    let mut block_idx: u32 = 1;
    while out.len() < dk_len {
        let mut mac = <Hmac<Sha384> as KeyInit>::new_from_slice(password)
            .expect("HMAC-SHA384 accepts any key size");
        mac.update(salt);
        mac.update(&block_idx.to_be_bytes());
        let mut u = mac.finalize().into_bytes();
        let mut t = u;
        for _ in 1..iterations {
            let mut next = <Hmac<Sha384> as KeyInit>::new_from_slice(password)
                .expect("HMAC-SHA384 accepts any key size");
            next.update(&u);
            u = next.finalize().into_bytes();
            for (tb, ub) in t.iter_mut().zip(u.iter()) {
                *tb ^= *ub;
            }
        }
        out.extend_from_slice(&t);
        block_idx = block_idx.saturating_add(1);
    }
    out.truncate(dk_len);
    out
}

#[derive(Debug, Default)]
struct ChatLockState {
    unlocked_until: Option<Instant>,
    pending_token: Option<String>,
    pending_ttl_secs: u64,
    failed_attempts: u32,
    lockout_until: Option<Instant>,
}

/// Coordinates temporary in-memory unlocking of locked/hidden chats with brute-force protection
/// and one-time browser unlock tokens. Secret codes never enter MCP tool arguments or disk logs.
pub struct ChatLockHub {
    state: RwLock<ChatLockState>,
    tx: watch::Sender<bool>,
}

impl Default for ChatLockHub {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatLockHub {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(false);
        Self {
            state: RwLock::new(ChatLockState::default()),
            tx,
        }
    }

    pub fn is_unlocked(&self) -> bool {
        self.remaining_seconds().is_some()
    }

    pub fn remaining_seconds(&self) -> Option<u64> {
        let mut guard = self.state.write().expect("chat lock hub poisoned");
        let until = guard.unlocked_until?;
        let now = Instant::now();
        if now >= until {
            guard.unlocked_until = None;
            drop(guard);
            self.tx.send_replace(false);
            None
        } else {
            Some(until.saturating_duration_since(now).as_secs().max(1))
        }
    }

    /// Issues or reuses the active single-use browser unlock token until consumed by unlock or cleared by `lock`.
    pub fn begin_browser_unlock(&self, ttl_secs: u64) -> String {
        let clamped_ttl = ttl_secs.clamp(MIN_UNLOCK_TTL_SECS, MAX_UNLOCK_TTL_SECS);
        let mut guard = self.state.write().expect("chat lock hub poisoned");
        guard.pending_ttl_secs = clamped_ttl;
        if let Some(ref existing) = guard.pending_token {
            return existing.clone();
        }
        let token = Uuid::new_v4().to_string();
        guard.pending_token = Some(token.clone());
        token
    }

    /// Returns the pending browser unlock duration in seconds clamped to allowed bounds.
    pub fn pending_ttl_secs(&self) -> u64 {
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        let raw = if guard.pending_ttl_secs > 0 {
            guard.pending_ttl_secs
        } else {
            DEFAULT_UNLOCK_TTL_SECS
        };
        raw.clamp(MIN_UNLOCK_TTL_SECS, MAX_UNLOCK_TTL_SECS)
    }

    /// Validates a browser unlock token in constant time without consuming it yet.
    pub fn validate_browser_token(&self, token: &str) -> bool {
        let guard = self.state.read().expect("chat lock hub poisoned");
        let Some(ref expected) = guard.pending_token else {
            return false;
        };
        !token.is_empty() && constant_time_eq(expected, token)
    }

    /// Returns remaining lockout cooldown seconds if currently in brute-force lockout.
    pub fn lockout_remaining_secs(&self) -> Option<u64> {
        let now = Instant::now();
        let guard = self.state.read().expect("chat lock hub poisoned");
        guard
            .lockout_until
            .filter(|until| now < *until)
            .map(|until| until.saturating_duration_since(now).as_secs().max(1))
    }

    /// Returns how many failed attempts remain before brute-force lockout triggers.
    pub fn remaining_attempts(&self) -> u32 {
        let now = Instant::now();
        let guard = self.state.read().expect("chat lock hub poisoned");
        if guard.lockout_until.is_some_and(|until| now < until) {
            return 0;
        }
        MAX_FAILED_ATTEMPTS.saturating_sub(guard.failed_attempts)
    }

    /// Runs a constant-time dummy PBKDF2-HMAC-SHA512 derivation when no real secret code
    /// is configured, ensuring identical CPU timing and zero configuration oracle.
    pub fn run_dummy_verify(candidate: &str) -> bool {
        let derived = pbkdf2_hmac_sha512(
            candidate.as_bytes(),
            b"whatsapp-mcp-rs-dummy-lock-salt-v1",
            LOCAL_PBKDF2_ITERATIONS,
            32,
        );
        // Constant-time comparison against an unmatchable target, then always return false.
        let _ = constant_time_eq_bytes(&derived, &[0u8; 32]);
        false
    }

    /// Verifies `candidate` against `stored` and unlocks locked chats in memory for `ttl_secs`.
    pub fn verify_and_unlock(
        &self,
        candidate: &str,
        stored: &StoredSecretCode,
        ttl_secs: Option<u64>,
    ) -> AppResult<u64> {
        self.verify_and_unlock_optional(candidate, Some(stored), ttl_secs)
    }

    /// Zero-oracle unlock verification: when `stored` is `None`, runs constant-time dummy
    /// PBKDF2 and applies the exact same failure counter and lockout without revealing whether
    /// any secret code or hidden chats exist.
    pub fn verify_and_unlock_optional(
        &self,
        candidate: &str,
        stored: Option<&StoredSecretCode>,
        ttl_secs: Option<u64>,
    ) -> AppResult<u64> {
        let now = Instant::now();
        {
            let guard = self.state.read().expect("chat lock hub poisoned");
            if let Some(until) = guard.lockout_until
                && now < until
            {
                let wait = until.saturating_duration_since(now).as_secs().max(1);
                return Err(AppError::Validation(format!(
                    "too many failed unlock attempts; try again in {wait}s"
                )));
            }
        }

        let valid = match stored {
            Some(verifier) => verifier.verify(candidate),
            None => Self::run_dummy_verify(candidate),
        };
        let mut guard = self.state.write().expect("chat lock hub poisoned");
        if !valid {
            guard.failed_attempts = guard.failed_attempts.saturating_add(1);
            if guard.failed_attempts >= MAX_FAILED_ATTEMPTS {
                guard.lockout_until = Some(now + Duration::from_secs(LOCKOUT_COOLDOWN_SECS));
                guard.failed_attempts = 0;
                return Err(AppError::Validation(format!(
                    "too many failed unlock attempts; try again in {LOCKOUT_COOLDOWN_SECS}s"
                )));
            }
            return Err(AppError::Validation("invalid secret code".to_string()));
        }

        let effective_ttl = ttl_secs
            .unwrap_or_else(|| {
                if guard.pending_ttl_secs > 0 {
                    guard.pending_ttl_secs
                } else {
                    DEFAULT_UNLOCK_TTL_SECS
                }
            })
            .clamp(MIN_UNLOCK_TTL_SECS, MAX_UNLOCK_TTL_SECS);

        guard.failed_attempts = 0;
        guard.lockout_until = None;
        guard.pending_token = None;
        guard.unlocked_until = Some(now + Duration::from_secs(effective_ttl));
        drop(guard);
        self.tx.send_replace(true);
        Ok(effective_ttl)
    }

    /// Immediately re-locks hidden chats and invalidates any pending browser token.
    pub fn lock(&self) {
        let mut guard = self.state.write().expect("chat lock hub poisoned");
        guard.unlocked_until = None;
        guard.pending_token = None;
        guard.pending_ttl_secs = 0;
        drop(guard);
        self.tx.send_replace(false);
    }

    /// Waits up to `timeout_secs` for the user to complete browser/CLI unlock.
    pub async fn wait_for_unlock(&self, timeout_secs: u64) -> bool {
        if self.is_unlocked() {
            return true;
        }
        let mut rx = self.tx.subscribe();
        let deadline = tokio::time::sleep(Duration::from_secs(timeout_secs.min(180)));
        tokio::pin!(deadline);

        loop {
            if self.is_unlocked() {
                return true;
            }
            tokio::select! {
                _ = &mut deadline => return self.is_unlocked(),
                changed = rx.changed() => {
                    if changed.is_err() {
                        return self.is_unlocked();
                    }
                    if *rx.borrow_and_update() && self.is_unlocked() {
                        return true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_secret_code_verifies_and_rejects_wrong_input() {
        let stored = StoredSecretCode::create_local("mi-codigo-secreto-2026").unwrap();
        assert_eq!(stored.source, "local");
        assert!(stored.verify("mi-codigo-secreto-2026"));
        assert!(!stored.verify("otro-codigo"));
        assert!(!stored.verify(""));
    }

    #[test]
    fn pbkdf2_hmac_sha512_matches_known_vector() {
        // RFC / standard test vector: PBKDF2-HMAC-SHA512("password", "salt", 1, 64)
        let dk = pbkdf2_hmac_sha512(b"password", b"salt", 1, 64);
        let hex: String = dk.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "867f70cf1ade02cff3752599a3a53dc4af34c7a669815ae5d513554e1c8cf252c02d470a285a0501bad999bfe943c08f050235d7d68b1da55e63f73b60a57fce"
        );
    }

    #[test]
    fn hub_enforces_lockout_and_unlock_lock_lifecycle() {
        let stored = StoredSecretCode::create_local("1234").unwrap();
        let hub = ChatLockHub::new();

        let tok = hub.begin_browser_unlock(300);
        assert!(hub.validate_browser_token(&tok));
        assert!(!hub.validate_browser_token("wrong-token"));

        for _ in 0..MAX_FAILED_ATTEMPTS {
            assert!(hub.verify_and_unlock("9999", &stored, None).is_err());
        }
        let locked_err = hub.verify_and_unlock("1234", &stored, None).unwrap_err();
        assert!(locked_err.to_string().contains("too many failed"));

        // Fresh hub verifies cleanly and invalidates browser token
        let hub2 = ChatLockHub::new();
        let tok2 = hub2.begin_browser_unlock(300);
        let ttl = hub2.verify_and_unlock("1234", &stored, None).unwrap();
        assert_eq!(ttl, 300);
        assert!(hub2.is_unlocked());
        assert!(!hub2.validate_browser_token(&tok2));

        hub2.lock();
        assert!(!hub2.is_unlocked());

        // Zero-oracle unconfigured hub behaves identically to wrong code + lockout
        let hub_unconfigured = ChatLockHub::new();
        for _ in 0..(MAX_FAILED_ATTEMPTS - 1) {
            let err = hub_unconfigured
                .verify_and_unlock_optional("anything", None, None)
                .unwrap_err();
            assert!(err.to_string().contains("invalid secret code"));
        }
        let lockout = hub_unconfigured
            .verify_and_unlock_optional("anything", None, None)
            .unwrap_err();
        assert!(lockout.to_string().contains("too many failed"));
        assert!(!hub_unconfigured.is_unlocked());
    }

    #[test]
    fn hub_supports_up_to_24h_ttl_and_reuses_pending_browser_token_until_consumed() {
        let stored = StoredSecretCode::create_local("clave-24h").unwrap();
        let hub = ChatLockHub::new();

        let tok_first = hub.begin_browser_unlock(360);
        let tok_second = hub.begin_browser_unlock(86_400);
        assert_eq!(tok_first, tok_second);
        assert!(hub.validate_browser_token(&tok_first));

        let granted = hub
            .verify_and_unlock("clave-24h", &stored, Some(120_000))
            .unwrap();
        assert_eq!(granted, MAX_UNLOCK_TTL_SECS);
        assert_eq!(MAX_UNLOCK_TTL_SECS, 86_400);
        assert!(!hub.validate_browser_token(&tok_first));

        hub.lock();
        let tok_after_relock = hub.begin_browser_unlock(360);
        assert_ne!(tok_first, tok_after_relock);
        assert!(hub.validate_browser_token(&tok_after_relock));
    }
}
