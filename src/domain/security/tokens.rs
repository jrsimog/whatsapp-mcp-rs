//! Constant-time token verification, atomic private secret storage, bind security checks,
//! and HTTP `Host`/`Origin` DNS-rebinding policy.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::paths::write_private_secret;
pub use super::paths::{enforce_private_dir, enforce_private_file};
use crate::error::{AppError, AppResult};

/// Fixed-width constant-time comparison for secret tokens (`Bearer` API tokens, HMAC tags,
/// and pairing/unlock tokens). Compares 32-byte `SHA-256` digests combined with length parity
/// so execution time never leaks secret length.
pub fn constant_time_eq(expected: &str, supplied: &str) -> bool {
    let exp_hash = Sha256::digest(expected.as_bytes());
    let sup_hash = Sha256::digest(supplied.as_bytes());
    let mut diff = expected.len() ^ supplied.len();
    for (&a, &b) in exp_hash.iter().zip(sup_hash.iter()) {
        diff |= usize::from(a ^ b);
    }
    diff == 0
}

/// Default location of the daemon's auto-generated API bearer token.
pub fn api_token_path(store_dir: &Path) -> PathBuf {
    store_dir.join(".api_token")
}

/// File storing the active local HTTP control API URL bound by the running daemon (`0600`).
pub fn api_url_path(store_dir: &Path) -> PathBuf {
    store_dir.join(".api_url")
}

/// Persists the active bound API URL to `store_dir/.api_url` with `0700`/`0600` permissions.
pub fn write_active_api_url(store_dir: &Path, url: &str) -> AppResult<()> {
    enforce_private_dir(store_dir)?;
    write_private_secret(&api_url_path(store_dir), url.trim())
}

/// Reads the daemon's currently bound API URL from `store_dir/.api_url` if present and non-empty.
pub fn read_active_api_url(store_dir: &Path) -> Option<String> {
    let path = api_url_path(store_dir);
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Removes `store_dir/.api_url` cleanly during graceful daemon shutdown.
pub fn remove_active_api_url(store_dir: &Path) {
    drop(std::fs::remove_file(api_url_path(store_dir)));
}

/// Removes `store_dir/.api_url` only if its current contents match `expected_url`,
/// preventing an exiting older daemon from deleting a `.api_url` written by a newer instance.
pub fn remove_active_api_url_if_matches(store_dir: &Path, expected_url: &str) {
    if read_active_api_url(store_dir).as_deref() == Some(expected_url.trim()) {
        remove_active_api_url(store_dir);
    }
}

/// Resolves the daemon base URL: explicit CLI/env override -> `store_dir/.api_url` -> `default_url`.
pub fn resolve_api_url(store_dir: &Path, explicit: Option<&str>, default_url: &str) -> String {
    if let Some(url) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return url.to_string();
    }
    if let Some(discovered) = read_active_api_url(store_dir) {
        return discovered;
    }
    default_url.to_string()
}

/// Loads `override_token` if provided, otherwise reads `store_dir/.api_token`,
/// creating a fresh random UUID v4 token with `0600` permissions if absent.
pub fn load_or_create_api_token(
    store_dir: &Path,
    override_token: Option<&str>,
) -> AppResult<String> {
    if let Some(tok) = override_token.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(tok.to_string());
    }

    enforce_private_dir(store_dir)?;
    let path = api_token_path(store_dir);
    if path.exists() {
        let existing = std::fs::read_to_string(&path)?;
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            enforce_private_file(&path)?;
            return Ok(trimmed.to_string());
        }
    }

    let generated = Uuid::new_v4().to_string();
    write_private_secret(&path, &generated)?;
    Ok(generated)
}

/// Reads an existing token from `override_token` or `store_dir/.api_token` if present.
pub fn load_existing_api_token(
    store_dir: &Path,
    override_token: Option<&str>,
) -> AppResult<Option<String>> {
    if let Some(tok) = override_token.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(Some(tok.to_string()));
    }
    let path = api_token_path(store_dir);
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

/// Returns `true` when `bind` targets a loopback interface (`127.0.0.1`, `localhost`, `::1`).
pub fn is_loopback_bind(bind: &str) -> bool {
    let trimmed = bind.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Ok(sock) = trimmed.parse::<std::net::SocketAddr>() {
        return sock.ip().is_loopback();
    }
    let host = extract_host_without_port(trimmed);
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return ip.is_loopback();
    }
    host.eq_ignore_ascii_case("localhost")
}

/// Enforces fail-closed startup when binding outside loopback (`0.0.0.0`, LAN IP, `[::]`) or when `--allow-remote` is set.
pub fn validate_bind_security(
    bind: &str,
    api_token: Option<&str>,
    allow_remote: bool,
) -> AppResult<()> {
    if !allow_remote && is_loopback_bind(bind) {
        return Ok(());
    }
    if !allow_remote {
        return Err(AppError::Validation(format!(
            "refusing to bind non-loopback address '{bind}' without explicit --allow-remote (or WA_ALLOW_REMOTE=true)"
        )));
    }
    let strong_token = api_token.map(str::trim).filter(|t| t.len() >= 16).is_some();
    if !strong_token {
        return Err(AppError::Validation(format!(
            "refusing remote access on '{bind}' without a strong API bearer token (>= 16 chars)"
        )));
    }
    Ok(())
}

/// Validates primary and optional read-only bearer tokens across loopback and non-loopback binds.
///
/// Rejects blank `Some("")` read-only tokens, rejects identical primary and read-only tokens in
/// constant time, and enforces `>= 16` non-whitespace characters for both tokens on remote binds.
pub fn validate_bind_security_full(
    bind: &str,
    api_token: Option<&str>,
    read_only_api_token: Option<&str>,
    allow_remote: bool,
) -> AppResult<()> {
    if let Some(ro_raw) = read_only_api_token {
        let ro = ro_raw.trim();
        if ro.is_empty() {
            return Err(AppError::Validation(
                "read-only API bearer token (--read-only-api-token) must not be empty".to_string(),
            ));
        }
        if let Some(primary) = api_token.map(str::trim).filter(|s| !s.is_empty())
            && constant_time_eq(primary, ro)
        {
            return Err(AppError::Validation(
                "read-only API bearer token (--read-only-api-token) must differ from primary --api-token".to_string(),
            ));
        }
        if (allow_remote || !is_loopback_bind(bind)) && ro.len() < 16 {
            return Err(AppError::Validation(format!(
                "refusing remote access on '{bind}' without a strong --read-only-api-token (>= 16 chars)"
            )));
        }
    }
    validate_bind_security(bind, api_token, allow_remote)
}

/// Extracts a normalized lowercase hostname without brackets or port from `Host`, `Origin`, or bind strings.
fn extract_host_without_port(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme.split('/').next().unwrap_or(without_scheme);
    if authority.is_empty()
        || authority
            .chars()
            .any(|c| c.is_ascii_whitespace() || matches!(c, '@' | '?' | '#' | '\\'))
    {
        return String::new();
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return String::new();
        };
        let valid_after = after.is_empty()
            || (after.starts_with(':')
                && !after[1..].is_empty()
                && after[1..].bytes().all(|b| b.is_ascii_digit()));
        if !valid_after || host.is_empty() || host.contains('[') {
            return String::new();
        }
        return host.to_ascii_lowercase();
    }
    match authority.matches(':').count() {
        0 => authority.to_ascii_lowercase(),
        1 => {
            let Some((host, port)) = authority.split_once(':') else {
                return String::new();
            };
            if host.is_empty() || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                String::new()
            } else {
                host.to_ascii_lowercase()
            }
        }
        _ => {
            if authority.parse::<std::net::Ipv6Addr>().is_ok() {
                authority.to_ascii_lowercase()
            } else {
                String::new()
            }
        }
    }
}

/// Strict `Host` / `Origin` allowlist preventing DNS-rebinding and cross-origin browser attacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedHostsPolicy {
    allow_any: bool,
    hosts: HashSet<String>,
}

impl Default for AllowedHostsPolicy {
    fn default() -> Self {
        Self::from_csv_and_bind(None, None)
    }
}

impl AllowedHostsPolicy {
    /// Builds an allowlist from `MCP_ALLOWED_HOSTS` (CSV) plus loopback defaults and the bound host.
    pub fn from_csv_and_bind(raw_csv: Option<&str>, bind_addr: Option<&str>) -> Self {
        let mut hosts: HashSet<String> = ["localhost", "127.0.0.1", "::1"]
            .into_iter()
            .map(String::from)
            .collect();
        let mut allow_any = false;

        if let Some(bind) = bind_addr {
            let h = extract_host_without_port(bind);
            if !h.is_empty() && h != "0.0.0.0" && h != "::" {
                hosts.insert(h);
            }
        }

        if let Some(csv) = raw_csv {
            for entry in csv.split(',') {
                let h = extract_host_without_port(entry);
                if h.is_empty() {
                    continue;
                }
                if h == "*" {
                    allow_any = true;
                } else {
                    hosts.insert(h);
                }
            }
        }

        Self { allow_any, hosts }
    }

    /// Returns `true` when `host_header` matches an allowlisted host.
    pub fn is_host_allowed(&self, host_header: &str) -> bool {
        if self.allow_any {
            return true;
        }
        let host = extract_host_without_port(host_header);
        !host.is_empty() && self.hosts.contains(&host)
    }

    /// Returns `true` when `origin_header` is empty or matches an allowlisted host (rejecting `null`).
    pub fn is_origin_allowed(&self, origin_header: &str) -> bool {
        let trimmed = origin_header.trim();
        if trimmed.is_empty() {
            return true;
        }
        if trimmed.eq_ignore_ascii_case("null") {
            return false;
        }
        self.is_host_allowed(trimmed)
    }

    /// Validates HTTP `Host` and `Origin` headers on `/api/*` and `/mcp`.
    pub fn validate_http_headers(&self, host: Option<&str>, origin: Option<&str>) -> AppResult<()> {
        let clean_host = host.map(str::trim).filter(|s| !s.is_empty());
        if !self.allow_any {
            let Some(h) = clean_host else {
                return Err(AppError::Validation(
                    "missing Host header on HTTP control request".to_string(),
                ));
            };
            if !self.is_host_allowed(h) {
                return Err(AppError::Validation(format!(
                    "blocked untrusted Host header '{h}' (configure --allowed-hosts / MCP_ALLOWED_HOSTS to allow it)"
                )));
            }
        }
        if let Some(o) = origin.map(str::trim).filter(|s| !s.is_empty())
            && !self.is_origin_allowed(o)
        {
            return Err(AppError::Validation(format!(
                "blocked untrusted Origin header '{o}' (configure --allowed-hosts / MCP_ALLOWED_HOSTS to allow it)"
            )));
        }
        Ok(())
    }
}

/// Authorization scope resolved from an incoming HTTP or Streamable MCP `Bearer` token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BearerScope {
    /// Full access governed by the daemon's configured [`super::SecurityPolicy`].
    Full,
    /// Hard read-only access enforced regardless of whether the daemon allows writes.
    ReadOnly,
}

/// Evaluates a supplied bearer token in constant time against the primary and optional read-only tokens.
pub fn authenticate_bearer_scope(
    primary_token: Option<&str>,
    read_only_token: Option<&str>,
    supplied: Option<&str>,
) -> Option<BearerScope> {
    let primary = primary_token.map(str::trim).filter(|s| !s.is_empty());
    let ro = read_only_token.map(str::trim).filter(|s| !s.is_empty());
    if primary.is_none() && ro.is_none() {
        return Some(BearerScope::Full);
    }
    let tok = supplied.map(str::trim).filter(|s| !s.is_empty())?;
    let matches_primary = primary.is_some_and(|p| constant_time_eq(p, tok));
    let matches_ro = ro.is_some_and(|r| constant_time_eq(r, tok));
    if matches_primary {
        Some(BearerScope::Full)
    } else if matches_ro {
        Some(BearerScope::ReadOnly)
    } else {
        None
    }
}
