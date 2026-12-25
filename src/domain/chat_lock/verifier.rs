//! PBKDF2-HMAC-SHA384/SHA512 secret-code verifier for restricted/locked WhatsApp chats.

use std::num::NonZeroU32;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use ring::pbkdf2::{
    Algorithm as Pbkdf2Algorithm, PBKDF2_HMAC_SHA384, PBKDF2_HMAC_SHA512, derive as pbkdf2_derive,
};
use ring::rand::SystemRandom;
use serde::{Deserialize, Serialize};
use whatsapp_rust::waproto::whatsapp as wa;

use crate::error::{AppError, AppResult};

pub(super) const MAX_PBKDF2_ITERATIONS: u32 = 2_000_000;
pub(super) const LOCAL_PBKDF2_ITERATIONS: u32 = 120_000;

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
        let salt: [u8; 32] = ring::rand::generate(&SystemRandom::new())
            .map_err(|_| AppError::Storage("CSPRNG failure generating chat-lock salt".to_string()))?
            .expose();
        let mut derived = pbkdf2_hmac_sha512(code.as_bytes(), &salt, LOCAL_PBKDF2_ITERATIONS, 64);
        let key_len = derived.len();
        let expected_b64 = B64.encode(&derived);
        zeroize::Zeroize::zeroize(&mut derived);
        Ok(Self {
            source: "local".to_string(),
            algorithm: "pbkdf2_hmac_sha512".to_string(),
            salt_b64: B64.encode(salt),
            iterations: LOCAL_PBKDF2_ITERATIONS,
            key_len,
            expected_b64,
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
            return run_constant_time_dummy_pbkdf2(candidate);
        }
        let (Ok(mut salt), Ok(mut expected)) =
            (B64.decode(&self.salt_b64), B64.decode(&self.expected_b64))
        else {
            return run_constant_time_dummy_pbkdf2(candidate);
        };
        if expected.len() != self.key_len {
            zeroize::Zeroize::zeroize(&mut salt);
            zeroize::Zeroize::zeroize(&mut expected);
            return run_constant_time_dummy_pbkdf2(candidate);
        }
        let alg = match self.algorithm.as_str() {
            "pbkdf2_hmac_sha512" => PBKDF2_HMAC_SHA512,
            "pbkdf2_hmac_sha384" => PBKDF2_HMAC_SHA384,
            _ => {
                zeroize::Zeroize::zeroize(&mut salt);
                zeroize::Zeroize::zeroize(&mut expected);
                return run_constant_time_dummy_pbkdf2(candidate);
            }
        };
        let mut derived = pbkdf2_derive_vec(
            alg,
            candidate.as_bytes(),
            &salt,
            self.iterations,
            self.key_len,
        );
        let matched = constant_time_eq_bytes(&derived, &expected);
        zeroize::Zeroize::zeroize(&mut derived);
        zeroize::Zeroize::zeroize(&mut salt);
        zeroize::Zeroize::zeroize(&mut expected);
        matched
    }
}

fn run_constant_time_dummy_pbkdf2(candidate: &str) -> bool {
    static DUMMY_SALT: std::sync::LazyLock<[u8; 32]> =
        std::sync::LazyLock::new(
            || match ring::rand::generate::<[u8; 32]>(&SystemRandom::new()) {
                Ok(bytes) => bytes.expose(),
                Err(_) => {
                    let a = *uuid::Uuid::new_v4().as_bytes();
                    let b = *uuid::Uuid::new_v4().as_bytes();
                    std::array::from_fn(|i| if i < 16 { a[i] } else { b[i - 16] })
                }
            },
        );
    let salt: &[u8; 32] = &DUMMY_SALT;
    let mut dummy = pbkdf2_derive_vec(
        PBKDF2_HMAC_SHA512,
        candidate.as_bytes(),
        salt,
        LOCAL_PBKDF2_ITERATIONS,
        64,
    );
    std::hint::black_box(constant_time_eq_bytes(&dummy[..32], salt));
    zeroize::Zeroize::zeroize(&mut dummy);
    false
}

pub(super) fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

fn pbkdf2_derive_vec(
    alg: Pbkdf2Algorithm,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    dk_len: usize,
) -> Vec<u8> {
    let Some(nz) = NonZeroU32::new(iterations) else {
        return Vec::new();
    };
    let mut out = vec![0u8; dk_len];
    pbkdf2_derive(alg, nz, salt, password, &mut out);
    out
}

pub(super) fn pbkdf2_hmac_sha512(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    dk_len: usize,
) -> Vec<u8> {
    pbkdf2_derive_vec(PBKDF2_HMAC_SHA512, password, salt, iterations, dk_len)
}
