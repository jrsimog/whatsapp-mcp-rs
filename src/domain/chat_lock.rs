//! Zero-oracle restricted/locked WhatsApp chat unlock verifier and ephemeral browser token hub.

mod verifier;

use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use ring::rand::SystemRandom;
use tokio::sync::watch;
use uuid::Uuid;

use crate::domain::security::constant_time_eq;
use crate::error::{AppError, AppResult};

use self::verifier::{LOCAL_PBKDF2_ITERATIONS, constant_time_eq_bytes, pbkdf2_hmac_sha512};

pub use self::verifier::StoredSecretCode;

/// SQLite `app_metadata` key storing the active chat-lock secret-code verifier.
pub const CHAT_LOCK_META_KEY: &str = "chat_lock_secret_code";
/// Default temporary unlock TTL in seconds (6 minutes).
pub const DEFAULT_UNLOCK_TTL_SECS: u64 = 360;
/// Minimum allowed unlock TTL in seconds (3 minutes).
pub const MIN_UNLOCK_TTL_SECS: u64 = 180;
/// Maximum allowed unlock TTL in seconds (24 hours).
pub const MAX_UNLOCK_TTL_SECS: u64 = 86_400;
/// Time-to-live for an unconsumed single-use browser `/unlock` token (15 minutes).
pub const PENDING_BROWSER_TOKEN_TTL_SECS: u64 = 900;

const MAX_FAILED_ATTEMPTS: u32 = 5;
const LOCKOUT_COOLDOWN_SECS: u64 = 60;

/// Outcome of a successful atomic browser unlock verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnlockOutcome {
    /// Granted unlock duration in seconds.
    pub expires_in_seconds: u64,
}

/// Typed failure returned by [`ChatLockHub::verify_browser_unlock_optional`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserUnlockError {
    /// Browser token is empty, invalid, expired, or already burned/consumed.
    InvalidToken,
    /// Brute-force lockout is active or was triggered by this attempt.
    LockedOut { retry_after_seconds: u64 },
    /// Secret code did not match; reports remaining attempts before lockout.
    InvalidSecretCode { remaining_attempts: u32 },
}

#[derive(Debug, Default)]
struct ChatLockState {
    unlocked_until: Option<Instant>,
    pending_token: Option<String>,
    pending_token_expires_at: Option<Instant>,
    pending_ttl_secs: u64,
    failed_attempts: u32,
    lockout_until: Option<Instant>,
}

/// Coordinates temporary in-memory unlocking of locked/hidden chats with brute-force protection
/// and one-time browser unlock tokens. Secret codes never enter MCP tool arguments or disk logs.
pub struct ChatLockHub {
    state: RwLock<ChatLockState>,
    verify_gate: Mutex<()>,
    tx: watch::Sender<bool>,
    dummy_salt: [u8; 32],
}

impl Default for ChatLockHub {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatLockHub {
    /// Initializes a locked hub with a fresh per-instance 32-byte CSPRNG dummy salt.
    pub fn new() -> Self {
        let (tx, _) = watch::channel(false);
        let dummy_salt: [u8; 32] = match ring::rand::generate(&SystemRandom::new()) {
            Ok(rand_bytes) => rand_bytes.expose(),
            Err(_) => {
                let first = *Uuid::new_v4().as_bytes();
                let second = *Uuid::new_v4().as_bytes();
                std::array::from_fn(|i| if i < 16 { first[i] } else { second[i - 16] })
            }
        };
        Self {
            state: RwLock::new(ChatLockState::default()),
            verify_gate: Mutex::new(()),
            tx,
            dummy_salt,
        }
    }

    /// Returns `true` when hidden chats are currently unlocked and the TTL has not expired.
    pub fn is_unlocked(&self) -> bool {
        self.remaining_seconds().is_some()
    }

    /// Returns remaining unlock seconds using a shared read lock on the fast path.
    pub fn remaining_seconds(&self) -> Option<u64> {
        let now = Instant::now();
        {
            let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
            let until = guard.unlocked_until?;
            if now < until {
                return Some(until.saturating_duration_since(now).as_secs().max(1));
            }
        }
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        let until = guard.unlocked_until?;
        if now >= until {
            guard.unlocked_until = None;
            drop(guard);
            self.tx.send_replace(false);
            None
        } else {
            Some(until.saturating_duration_since(now).as_secs().max(1))
        }
    }

    /// Issues or reuses an unexpired single-use browser unlock token (15-minute TTL).
    pub fn begin_browser_unlock(&self, ttl_secs: u64) -> String {
        let now = Instant::now();
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        guard.pending_ttl_secs = ttl_secs.clamp(MIN_UNLOCK_TTL_SECS, MAX_UNLOCK_TTL_SECS);
        if let (Some(existing), Some(exp)) = (&guard.pending_token, guard.pending_token_expires_at)
            && now < exp
        {
            return existing.clone();
        }
        let token = Uuid::new_v4().to_string();
        guard.pending_token = Some(token.clone());
        guard.pending_token_expires_at =
            Some(now + Duration::from_secs(PENDING_BROWSER_TOKEN_TTL_SECS));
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

    /// Validates an unexpired browser unlock token in constant time without consuming it yet.
    pub fn validate_browser_token(&self, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let now = Instant::now();
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        Self::token_matches(&guard, token, now)
    }

    /// Returns remaining lockout cooldown seconds if currently in brute-force lockout.
    pub fn lockout_remaining_secs(&self) -> Option<u64> {
        let now = Instant::now();
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        guard
            .lockout_until
            .filter(|until| now < *until)
            .map(|until| until.saturating_duration_since(now).as_secs().max(1))
    }

    /// Returns how many failed attempts remain before brute-force lockout triggers.
    pub fn remaining_attempts(&self) -> u32 {
        let now = Instant::now();
        let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
        if guard.lockout_until.is_some_and(|until| now < until) {
            0
        } else {
            MAX_FAILED_ATTEMPTS.saturating_sub(guard.failed_attempts)
        }
    }

    /// Runs a constant-time 64-byte dummy PBKDF2-HMAC-SHA512 derivation using the per-instance
    /// CSPRNG salt when no real secret code is configured, preventing configuration oracles.
    pub fn run_dummy_verify(&self, candidate: &str) -> bool {
        let mut derived = pbkdf2_hmac_sha512(
            candidate.as_bytes(),
            &self.dummy_salt,
            LOCAL_PBKDF2_ITERATIONS,
            64,
        );
        std::hint::black_box(constant_time_eq_bytes(&derived[..32], &self.dummy_salt));
        zeroize::Zeroize::zeroize(&mut derived);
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

    /// Zero-oracle unlock verification burning any pending browser token upon lockout.
    pub fn verify_and_unlock_optional(
        &self,
        candidate: &str,
        stored: Option<&StoredSecretCode>,
        ttl_secs: Option<u64>,
    ) -> AppResult<u64> {
        self.evaluate_unlock_attempt(None, candidate, stored, ttl_secs)
            .map_err(|err| match err {
                BrowserUnlockError::LockedOut {
                    retry_after_seconds,
                } => AppError::Validation(format!(
                    "too many failed unlock attempts; try again in {retry_after_seconds}s"
                )),
                BrowserUnlockError::InvalidToken | BrowserUnlockError::InvalidSecretCode { .. } => {
                    AppError::Validation("invalid secret code".to_string())
                }
            })
    }

    /// Atomically verifies a browser unlock token and candidate secret code, consuming the token
    /// on success and permanently burning it if brute-force lockout is reached.
    pub fn verify_browser_unlock_optional(
        &self,
        browser_token: &str,
        candidate: &str,
        stored: Option<&StoredSecretCode>,
        ttl_secs: Option<u64>,
    ) -> Result<UnlockOutcome, BrowserUnlockError> {
        if browser_token.is_empty() {
            return Err(BrowserUnlockError::InvalidToken);
        }
        let expires_in_seconds =
            self.evaluate_unlock_attempt(Some(browser_token), candidate, stored, ttl_secs)?;
        Ok(UnlockOutcome { expires_in_seconds })
    }

    fn check_attempt_gate(
        guard: &ChatLockState,
        browser_token: Option<&str>,
        now: Instant,
    ) -> Result<(), BrowserUnlockError> {
        if let Some(tok) = browser_token
            && !Self::token_matches(guard, tok, now)
        {
            return Err(BrowserUnlockError::InvalidToken);
        }
        if let Some(until) = guard.lockout_until
            && now < until
        {
            return Err(BrowserUnlockError::LockedOut {
                retry_after_seconds: until.saturating_duration_since(now).as_secs().max(1),
            });
        }
        Ok(())
    }

    fn evaluate_unlock_attempt(
        &self,
        browser_token: Option<&str>,
        candidate: &str,
        stored: Option<&StoredSecretCode>,
        ttl_secs: Option<u64>,
    ) -> Result<u64, BrowserUnlockError> {
        let _serial = self.verify_gate.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        {
            let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
            Self::check_attempt_gate(&guard, browser_token, now)?;
        }

        let valid = match stored {
            Some(verifier) => verifier.verify(candidate),
            None => self.run_dummy_verify(candidate),
        };
        let commit_now = Instant::now();
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        Self::check_attempt_gate(&guard, browser_token, commit_now)?;
        if !valid {
            guard.failed_attempts = guard.failed_attempts.saturating_add(1);
            if guard.failed_attempts >= MAX_FAILED_ATTEMPTS {
                guard.lockout_until = Some(commit_now + Duration::from_secs(LOCKOUT_COOLDOWN_SECS));
                guard.failed_attempts = 0;
                guard.pending_token = None;
                guard.pending_token_expires_at = None;
                return Err(BrowserUnlockError::LockedOut {
                    retry_after_seconds: LOCKOUT_COOLDOWN_SECS,
                });
            }
            return Err(BrowserUnlockError::InvalidSecretCode {
                remaining_attempts: MAX_FAILED_ATTEMPTS.saturating_sub(guard.failed_attempts),
            });
        }

        let fallback_ttl = if guard.pending_ttl_secs > 0 {
            guard.pending_ttl_secs
        } else {
            DEFAULT_UNLOCK_TTL_SECS
        };
        let effective_ttl = ttl_secs
            .unwrap_or(fallback_ttl)
            .clamp(MIN_UNLOCK_TTL_SECS, MAX_UNLOCK_TTL_SECS);
        guard.failed_attempts = 0;
        guard.lockout_until = None;
        guard.pending_token = None;
        guard.pending_token_expires_at = None;
        guard.unlocked_until = Some(commit_now + Duration::from_secs(effective_ttl));
        drop(guard);
        self.tx.send_replace(true);
        Ok(effective_ttl)
    }

    fn token_matches(guard: &ChatLockState, supplied: &str, now: Instant) -> bool {
        let (Some(expected), Some(expires_at)) =
            (&guard.pending_token, guard.pending_token_expires_at)
        else {
            return false;
        };
        now < expires_at && constant_time_eq(expected, supplied)
    }

    /// Immediately re-locks hidden chats and invalidates any pending browser token.
    pub fn lock(&self) {
        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
        guard.unlocked_until = None;
        guard.pending_token = None;
        guard.pending_token_expires_at = None;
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
        let pin = format!("pin-{}", Uuid::new_v4());
        let wrong_pin = format!("pin-{}", Uuid::new_v4());
        let stored = StoredSecretCode::create_local(&pin).unwrap();
        assert_eq!(stored.source, "local");
        assert!(stored.verify(&pin));
        assert!(!stored.verify(&wrong_pin));
        assert!(!stored.verify(""));
    }

    /// Standard RFC test vector: `PBKDF2-HMAC-SHA512("password", "salt", 1, 64)`.
    #[test]
    fn pbkdf2_hmac_sha512_matches_known_vector() {
        let dk = pbkdf2_hmac_sha512(b"password", b"salt", 1, 64);
        let hex: String = dk.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "867f70cf1ade02cff3752599a3a53dc4af34c7a669815ae5d513554e1c8cf252c02d470a285a0501bad999bfe943c08f050235d7d68b1da55e63f73b60a57fce"
        );
    }

    #[test]
    fn hub_enforces_lockout_and_unlock_lock_lifecycle() {
        let pin = format!("pin-{}", Uuid::new_v4());
        let wrong_pin = format!("pin-{}", Uuid::new_v4());
        let stored = StoredSecretCode::create_local(&pin).unwrap();
        let hub = ChatLockHub::new();

        let tok = hub.begin_browser_unlock(300);
        assert!(hub.validate_browser_token(&tok));
        let bogus_tok = format!("pin-{}", Uuid::new_v4());
        assert!(!hub.validate_browser_token(&bogus_tok));

        for _ in 0..MAX_FAILED_ATTEMPTS {
            assert!(hub.verify_and_unlock(&wrong_pin, &stored, None).is_err());
        }
        assert!(!hub.validate_browser_token(&tok));
        let locked_err = hub.verify_and_unlock(&pin, &stored, None).unwrap_err();
        assert!(locked_err.to_string().contains("too many failed"));

        let hub2 = ChatLockHub::new();
        let tok2 = hub2.begin_browser_unlock(300);
        let ttl = hub2.verify_and_unlock(&pin, &stored, None).unwrap();
        assert_eq!(ttl, 300);
        assert!(hub2.is_unlocked());
        assert!(!hub2.validate_browser_token(&tok2));

        hub2.lock();
        assert!(!hub2.is_unlocked());

        let hub_unconfigured = ChatLockHub::new();
        let dummy_guess = format!("pin-{}", Uuid::new_v4());
        for _ in 0..(MAX_FAILED_ATTEMPTS - 1) {
            let err = hub_unconfigured
                .verify_and_unlock_optional(&dummy_guess, None, None)
                .unwrap_err();
            assert!(err.to_string().contains("invalid secret code"));
        }
        let lockout = hub_unconfigured
            .verify_and_unlock_optional(&dummy_guess, None, None)
            .unwrap_err();
        assert!(lockout.to_string().contains("too many failed"));
        assert!(!hub_unconfigured.is_unlocked());
    }

    #[test]
    fn hub_supports_up_to_24h_ttl_and_reuses_pending_browser_token_until_consumed() {
        let code = uuid::Uuid::new_v4().to_string();
        let stored = StoredSecretCode::create_local(&code).unwrap();
        let hub = ChatLockHub::new();

        let tok_first = hub.begin_browser_unlock(360);
        let tok_second = hub.begin_browser_unlock(86_400);
        assert_eq!(tok_first, tok_second);
        assert!(hub.validate_browser_token(&tok_first));

        let granted = hub
            .verify_and_unlock(&code, &stored, Some(120_000))
            .unwrap();
        assert_eq!(granted, MAX_UNLOCK_TTL_SECS);
        assert_eq!(MAX_UNLOCK_TTL_SECS, 86_400);
        assert!(!hub.validate_browser_token(&tok_first));

        hub.lock();
        let tok_after_relock = hub.begin_browser_unlock(360);
        assert_ne!(tok_first, tok_after_relock);
        assert!(hub.validate_browser_token(&tok_after_relock));
    }

    #[test]
    fn verify_browser_unlock_optional_consumes_or_burns_token_atomically() {
        let code = Uuid::new_v4().to_string();
        let wrong = Uuid::new_v4().to_string();
        let bogus_tok = Uuid::new_v4().to_string();
        let stored = StoredSecretCode::create_local(&code).unwrap();
        let hub = ChatLockHub::new();

        let tok = hub.begin_browser_unlock(420);
        assert_eq!(
            hub.verify_browser_unlock_optional(&bogus_tok, &code, Some(&stored), None),
            Err(BrowserUnlockError::InvalidToken)
        );
        assert_eq!(
            hub.verify_browser_unlock_optional(&tok, &wrong, Some(&stored), None),
            Err(BrowserUnlockError::InvalidSecretCode {
                remaining_attempts: 4
            })
        );
        let outcome = hub
            .verify_browser_unlock_optional(&tok, &code, Some(&stored), None)
            .unwrap();
        assert_eq!(outcome.expires_in_seconds, 420);
        assert!(hub.is_unlocked());
        assert_eq!(
            hub.verify_browser_unlock_optional(&tok, &code, Some(&stored), None),
            Err(BrowserUnlockError::InvalidToken)
        );
    }
}
