use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use crate::domain::jid::normalize_recipient;
use crate::domain::models::DraftConfirmation;
use crate::error::{AppError, AppResult};

const PENDING_SEND_TTL_SECS: i64 = 300;
const PENDING_SEND_MAX_ENTRIES: usize = 64;

/// Internal HTTP header indicating that the local MCP caller has already written an `audit.jsonl` record.
pub const INTERNAL_AUDITED_HEADER: &str = "x-wa-mcp-audited";

/// Constant-time byte comparison for secret tokens (`Bearer` API token and QR pairing token).
pub fn constant_time_eq(expected: &str, supplied: &str) -> bool {
    let exp = expected.as_bytes();
    let sup = supplied.as_bytes();
    let mut diff = exp.len() ^ sup.len();
    for (i, &e) in exp.iter().enumerate() {
        let s = sup.get(i).copied().unwrap_or(0);
        diff |= usize::from(e ^ s);
    }
    diff == 0
}

/// Enforces `0700` directory permissions on Unix so keys, messages, and tokens stay private.
pub fn enforce_private_dir(path: &Path) -> AppResult<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Enforces `0600` file permissions on Unix when the file exists.
pub fn enforce_private_file(path: &Path) -> AppResult<()> {
    if !path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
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
    let _ = std::fs::remove_file(api_url_path(store_dir));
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

fn write_private_secret(path: &Path, value: &str) -> AppResult<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(value.as_bytes())?;
        enforce_private_file(path)?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, value.as_bytes())?;
    }
    Ok(())
}

/// Strips invisible Unicode bidi/zero-width spoofing characters and ASCII control chars
/// (while preserving `\n`, `\r`, `\t`, Spanish accents, and emojis) from untrusted WhatsApp text.
pub fn scrub_untrusted_text(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    input
        .chars()
        .filter(|&c| {
            let code = c as u32;
            if code < 0x20 {
                return matches!(c, '\n' | '\r' | '\t');
            }
            !matches!(
                code,
                0x200B..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFEFF
            )
        })
        .collect()
}

/// Thread-safe sliding-window rate limiter protecting outbound WhatsApp writes from runaway loops.
#[derive(Debug)]
struct OutboundRateLimiter {
    max_per_minute: u32,
    timestamps: Mutex<VecDeque<Instant>>,
}

impl OutboundRateLimiter {
    fn new(max_per_minute: u32) -> Self {
        Self {
            max_per_minute,
            timestamps: Mutex::new(VecDeque::new()),
        }
    }

    fn check_and_record(&self) -> AppResult<()> {
        let now = Instant::now();
        let window = StdDuration::from_secs(60);
        let mut q = self
            .timestamps
            .lock()
            .expect("outbound rate limiter lock poisoned");
        while let Some(&front) = q.front() {
            if now.duration_since(front) >= window {
                q.pop_front();
            } else {
                break;
            }
        }
        if q.len() >= self.max_per_minute as usize {
            return Err(AppError::Validation(format!(
                "outbound rate limit exceeded: max {} sends per minute (anti-ban protection)",
                self.max_per_minute
            )));
        }
        q.push_back(now);
        Ok(())
    }
}

/// Policy enforcing read-only mode, allowlists, file-send sandboxing, rate limiting, scrubbing, and 2-step confirmation.
#[derive(Debug, Clone)]
pub struct SecurityPolicy {
    pub read_only: bool,
    pub allowed_recipients: Option<HashSet<String>>,
    pub allowed_chats: Option<HashSet<String>>,
    pub send_dirs: Option<Vec<PathBuf>>,
    pub store_dir: Option<PathBuf>,
    pub confirm_send: bool,
    pub scrub_inbound: bool,
    pub max_sends_per_minute: Option<u32>,
    rate_limiter: Option<Arc<OutboundRateLimiter>>,
}

impl Default for SecurityPolicy {
    fn default() -> Self {
        Self {
            read_only: false,
            allowed_recipients: None,
            allowed_chats: None,
            send_dirs: None,
            store_dir: None,
            confirm_send: false,
            scrub_inbound: true,
            max_sends_per_minute: None,
            rate_limiter: None,
        }
    }
}

impl SecurityPolicy {
    /// Builds a `SecurityPolicy`, normalizing any comma-separated recipient entries into JIDs.
    pub fn new(read_only: bool, raw_allowlist: Option<&str>) -> AppResult<Self> {
        let allowed_recipients = parse_jid_set(raw_allowlist)?;
        Ok(Self {
            read_only,
            allowed_recipients,
            ..Default::default()
        })
    }

    /// Configures chat read/write allowlist (`--allow-chats` / `WA_ALLOW_CHATS`).
    pub fn with_allowed_chats(mut self, raw_chats: Option<&str>) -> AppResult<Self> {
        self.allowed_chats = parse_jid_set(raw_chats)?;
        Ok(self)
    }

    /// Configures the daemon/MCP store directory so it is unconditionally blocked from `send_file`.
    pub fn with_store_dir(mut self, store_dir: Option<&Path>) -> Self {
        self.store_dir =
            store_dir.map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
        self
    }

    /// Configures allowed directory roots (`:` on Unix, `;` on Windows) for outbound media sends.
    pub fn with_send_dirs(mut self, raw_dirs: Option<&str>) -> AppResult<Self> {
        let Some(raw) = raw_dirs.map(str::trim).filter(|s| !s.is_empty()) else {
            self.send_dirs = None;
            return Ok(self);
        };
        let mut dirs = Vec::new();
        for entry in std::env::split_paths(raw) {
            if entry.as_os_str().is_empty() {
                continue;
            }
            let canon = std::fs::canonicalize(&entry).map_err(|e| {
                AppError::Validation(format!(
                    "invalid --send-dirs entry '{}': {e}",
                    entry.display()
                ))
            })?;
            if !canon.is_dir() {
                return Err(AppError::Validation(format!(
                    "--send-dirs entry '{}' is not a directory",
                    entry.display()
                )));
            }
            dirs.push(canon);
        }
        self.send_dirs = if dirs.is_empty() { None } else { Some(dirs) };
        Ok(self)
    }

    pub fn with_confirm_send(mut self, confirm_send: bool) -> Self {
        self.confirm_send = confirm_send;
        self
    }

    pub fn with_scrub_inbound(mut self, scrub_inbound: bool) -> Self {
        self.scrub_inbound = scrub_inbound;
        self
    }

    /// Configures a sliding-window per-minute outbound send cap (`Some(0)` or `None` disables it).
    pub fn with_max_sends_per_minute(mut self, max_per_minute: Option<u32>) -> Self {
        match max_per_minute.filter(|&n| n > 0) {
            Some(limit) => {
                self.max_sends_per_minute = Some(limit);
                self.rate_limiter = Some(Arc::new(OutboundRateLimiter::new(limit)));
            }
            None => {
                self.max_sends_per_minute = None;
                self.rate_limiter = None;
            }
        }
        self
    }

    /// Enforces the configured anti-ban outbound send rate limit when enabled.
    pub fn check_outbound_rate_limit(&self) -> AppResult<()> {
        if let Some(ref limiter) = self.rate_limiter {
            limiter.check_and_record()?;
        }
        Ok(())
    }

    /// Checks whether reading a chat JID is permitted when `allowed_chats` is set.
    pub fn is_chat_allowed(&self, chat_jid: &str) -> bool {
        let Some(ref allowed) = self.allowed_chats else {
            return true;
        };
        match normalize_recipient(chat_jid) {
            Ok(norm) => allowed.contains(&norm) || allowed.contains(chat_jid.trim()),
            Err(_) => allowed.contains(chat_jid.trim()),
        }
    }

    /// Checks whether reading any of `candidates` (e.g., LID + phone JID equivalents) is permitted.
    pub fn is_any_chat_allowed(&self, candidates: &[String]) -> bool {
        if self.allowed_chats.is_none() {
            return true;
        }
        candidates.iter().any(|c| self.is_chat_allowed(c))
    }

    /// Validates that reading a chat is allowed when `--allow-chats` is configured.
    pub fn check_chat_read_allowed(&self, chat_jid: &str) -> AppResult<()> {
        self.check_chat_read_candidates(chat_jid, &[chat_jid.to_string()])
    }

    /// Validates that reading `label` (or any equivalent JID in `candidates`) is permitted.
    pub fn check_chat_read_candidates(&self, label: &str, candidates: &[String]) -> AppResult<()> {
        if self.allowed_chats.is_some() && !self.is_any_chat_allowed(candidates) {
            return Err(AppError::Validation(format!(
                "chat '{label}' is not in the configured --allow-chats allowlist"
            )));
        }
        Ok(())
    }

    /// Validates whether a mutating operation targeting `recipient` is permitted.
    pub fn check_write_allowed(&self, recipient: Option<&str>) -> AppResult<()> {
        self.check_write_candidates(recipient, &[])
    }

    /// Validates whether a mutating operation targeting `target` (or any equivalent JID in `candidates`) is permitted.
    pub fn check_write_candidates(
        &self,
        target: Option<&str>,
        candidates: &[String],
    ) -> AppResult<()> {
        if self.read_only {
            return Err(AppError::Validation(
                "operation rejected: whatsapp-mcp-rs is running in read-only mode".to_string(),
            ));
        }

        if let Some(raw_target) = target {
            let primary = normalize_recipient(raw_target)?;
            let mut normalized_candidates = vec![primary.clone()];
            for cand in candidates {
                if let Ok(norm) = normalize_recipient(cand)
                    && !normalized_candidates.contains(&norm)
                {
                    normalized_candidates.push(norm);
                }
            }

            if let Some(ref allowed) = self.allowed_recipients
                && !normalized_candidates.iter().any(|c| allowed.contains(c))
            {
                return Err(AppError::Validation(format!(
                    "recipient '{primary}' is not in the configured allowlist"
                )));
            }
            if let Some(ref allowed_chats) = self.allowed_chats
                && !normalized_candidates
                    .iter()
                    .any(|c| allowed_chats.contains(c))
            {
                return Err(AppError::Validation(format!(
                    "recipient '{primary}' is not in the configured --allow-chats allowlist"
                )));
            }
        }

        Ok(())
    }

    /// Enforces path canonicalization, unconditional secret/store denylist, and `--send-dirs` sandbox.
    pub fn check_send_file_allowed(&self, media_path: &str) -> AppResult<PathBuf> {
        let trimmed = media_path.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation(
                "media_path must not be empty".to_string(),
            ));
        }

        let canon = std::fs::canonicalize(trimmed).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                AppError::NotFound(format!("media file not found: {trimmed}"))
            } else {
                AppError::Validation(format!("cannot access media file '{trimmed}': {e}"))
            }
        })?;

        if !canon.is_file() {
            return Err(AppError::Validation(format!(
                "media path is not a regular file: {}",
                canon.display()
            )));
        }

        if let Some(ref store_dir) = self.store_dir
            && canon.starts_with(store_dir)
        {
            return Err(AppError::Validation(format!(
                "security policy blocks sending files from the WhatsApp store directory: {}",
                canon.display()
            )));
        }

        if is_sensitive_path(&canon) {
            return Err(AppError::Validation(format!(
                "security policy blocks sending sensitive system or credential file: {}",
                canon.display()
            )));
        }

        if let Some(ref allowed_dirs) = self.send_dirs
            && !allowed_dirs.iter().any(|dir| canon.starts_with(dir))
        {
            return Err(AppError::Validation(format!(
                "security policy rejects '{}' because it is outside configured --send-dirs",
                canon.display()
            )));
        }

        Ok(canon)
    }
}

fn parse_jid_set(raw: Option<&str>) -> AppResult<Option<HashSet<String>>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(list) => {
            let mut set = HashSet::new();
            for item in list.split(',') {
                let trimmed = item.trim();
                if !trimmed.is_empty() {
                    set.insert(normalize_recipient(trimmed)?);
                }
            }
            if set.is_empty() {
                Ok(None)
            } else {
                Ok(Some(set))
            }
        }
    }
}

fn is_sensitive_path(canon: &Path) -> bool {
    if let Some(name) = canon.file_name().and_then(|n| n.to_str())
        && (name == ".api_token"
            || name == ".api_url"
            || name == ".env"
            || name.starts_with(".env.")
            || name == "id_rsa"
            || name == "id_ed25519")
    {
        return true;
    }

    for blocked in ["/etc/shadow", "/etc/gshadow", "/etc/passwd"] {
        if canon == Path::new(blocked) {
            return true;
        }
    }

    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let home_canon = std::fs::canonicalize(&home).unwrap_or(home);
        for rel in [
            ".ssh",
            ".gnupg",
            ".aws",
            ".kube",
            ".config/gcloud",
            ".config/whatsapp-mcp-rs",
        ] {
            let target = home_canon.join(rel);
            let target_canon = std::fs::canonicalize(&target).unwrap_or(target);
            if canon.starts_with(&target_canon) {
                return true;
            }
        }
    }

    false
}

/// Pending mutating action staged for explicit two-step `confirm_send` execution.
#[derive(Debug, Clone)]
pub enum PendingSendAction {
    SendText {
        recipient: String,
        message: String,
        reply_to_message_id: Option<String>,
        mentions: Vec<String>,
        typing_seconds: u8,
    },
    SendFile {
        recipient: String,
        media_path: String,
        caption: Option<String>,
    },
    SendAudio {
        recipient: String,
        media_path: String,
    },
    ForwardMessage {
        source_chat_jid: String,
        message_id: String,
        target_recipient: String,
    },
    SendPoll {
        recipient: String,
        question: String,
        options: Vec<String>,
        selectable_count: u32,
    },
    DeleteMessage {
        chat_jid: String,
        message_id: String,
        admin_sender_jid: Option<String>,
    },
    ClearChat {
        chat_jid: String,
        delete_starred: bool,
        delete_media: bool,
    },
    DeleteChat {
        chat_jid: String,
        delete_media: bool,
    },
    SendLocation {
        recipient: String,
        latitude: f64,
        longitude: f64,
        name: Option<String>,
        address: Option<String>,
    },
    SendContact {
        recipient: String,
        display_name: String,
        phone_number: String,
        organization: Option<String>,
    },
}

#[derive(Debug)]
struct PendingEntry {
    action: PendingSendAction,
    expires_at: DateTime<Utc>,
}

/// Ephemeral single-use in-memory store for two-step `--confirm-send` drafts.
#[derive(Debug, Default)]
pub struct PendingSendStore {
    entries: Mutex<HashMap<String, PendingEntry>>,
}

impl PendingSendStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn stage(
        &self,
        action_label: &str,
        recipient: &str,
        preview: &str,
        action: PendingSendAction,
    ) -> DraftConfirmation {
        let now = Utc::now();
        let token = Uuid::new_v4().to_string();
        let expires_at = now + Duration::seconds(PENDING_SEND_TTL_SECS);

        let mut map = self.entries.lock().expect("pending sends lock poisoned");
        map.retain(|_, v| v.expires_at > now);
        if map.len() >= PENDING_SEND_MAX_ENTRIES
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, v)| v.expires_at)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
        map.insert(token.clone(), PendingEntry { action, expires_at });

        DraftConfirmation {
            status: "confirmation_required".to_string(),
            confirm_token: token,
            expires_in_seconds: PENDING_SEND_TTL_SECS as u64,
            action: action_label.to_string(),
            recipient: recipient.to_string(),
            preview: preview.chars().take(180).collect(),
        }
    }

    pub fn take(&self, token: &str) -> AppResult<PendingSendAction> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Err(AppError::Validation(
                "confirm_token must not be empty".to_string(),
            ));
        }
        let now = Utc::now();
        let mut map = self.entries.lock().expect("pending sends lock poisoned");
        map.retain(|_, v| v.expires_at > now);
        map.remove(trimmed).map(|e| e.action).ok_or_else(|| {
            AppError::NotFound(
                "confirmation token is invalid, expired, or already used".to_string(),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn creates_and_reuses_private_api_token() {
        let dir = TempDir::new().unwrap();
        let store = dir.path().join("store");

        let t1 = load_or_create_api_token(&store, None).unwrap();
        let t2 = load_or_create_api_token(&store, None).unwrap();
        assert_eq!(t1, t2);
        assert!(!t1.is_empty());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&store).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(api_token_path(&store))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        let explicit = load_or_create_api_token(&store, Some("custom-secret")).unwrap();
        assert_eq!(explicit, "custom-secret");
    }

    #[test]
    fn enforces_read_only_and_allowlist_policy() {
        let ro = SecurityPolicy::new(true, None).unwrap();
        assert!(ro.check_write_allowed(Some("15550002222")).is_err());

        let allow = SecurityPolicy::new(false, Some("+1 555 000 2222, 12036301@g.us")).unwrap();
        assert!(allow.check_write_allowed(Some("15550002222")).is_ok());
        assert!(allow.check_write_allowed(Some("12036301@g.us")).is_ok());
        assert!(allow.check_write_allowed(Some("15550003333")).is_err());
    }

    #[test]
    fn blocks_store_dir_sensitive_files_and_enforces_send_dirs() {
        let dir = TempDir::new().unwrap();
        let store = dir.path().join("store");
        let allowed = dir.path().join("public");
        let outside = dir.path().join("other");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let token_file = api_token_path(&store);
        std::fs::write(&token_file, "secret").unwrap();
        let env_file = allowed.join(".env.prod");
        std::fs::write(&env_file, "KEY=VAL").unwrap();
        let ok_file = allowed.join("report.pdf");
        std::fs::write(&ok_file, b"%PDF-1.4").unwrap();
        let outside_file = outside.join("note.txt");
        std::fs::write(&outside_file, "hi").unwrap();

        let policy = SecurityPolicy::new(false, None)
            .unwrap()
            .with_store_dir(Some(&store))
            .with_send_dirs(Some(allowed.to_str().unwrap()))
            .unwrap();

        assert!(
            policy
                .check_send_file_allowed(token_file.to_str().unwrap())
                .is_err()
        );
        assert!(
            policy
                .check_send_file_allowed(env_file.to_str().unwrap())
                .is_err()
        );
        assert!(
            policy
                .check_send_file_allowed(outside_file.to_str().unwrap())
                .is_err()
        );
        assert!(
            policy
                .check_send_file_allowed(ok_file.to_str().unwrap())
                .is_ok()
        );
    }

    #[test]
    fn scrubs_bidi_and_preserves_spanish_accents() {
        let raw = "Hola\u{202E} Ana, mañana trámite café \u{200B}🔒\nok\x00";
        let cleaned = scrub_untrusted_text(raw);
        assert_eq!(cleaned, "Hola Ana, mañana trámite café 🔒\nok");
    }

    #[test]
    fn resolves_and_cleans_up_active_api_url_discovery_file() {
        let dir = TempDir::new().unwrap();
        let store = dir.path().join("store");

        assert_eq!(
            resolve_api_url(&store, None, "http://127.0.0.1:18785"),
            "http://127.0.0.1:18785"
        );
        write_active_api_url(&store, "http://127.0.0.1:41234").unwrap();
        assert_eq!(
            read_active_api_url(&store).as_deref(),
            Some("http://127.0.0.1:41234")
        );
        assert_eq!(
            resolve_api_url(&store, None, "http://127.0.0.1:18785"),
            "http://127.0.0.1:41234"
        );
        assert_eq!(
            resolve_api_url(
                &store,
                Some("http://127.0.0.1:9999"),
                "http://127.0.0.1:18785"
            ),
            "http://127.0.0.1:9999"
        );
        remove_active_api_url_if_matches(&store, "http://127.0.0.1:59999");
        assert_eq!(
            read_active_api_url(&store).as_deref(),
            Some("http://127.0.0.1:41234")
        );
        remove_active_api_url_if_matches(&store, "http://127.0.0.1:41234");
        assert!(read_active_api_url(&store).is_none());
    }

    #[test]
    fn candidate_aware_checks_accept_lid_equivalent() {
        let policy = SecurityPolicy::new(false, Some("15550002222"))
            .unwrap()
            .with_allowed_chats(Some("15550002222"))
            .unwrap();

        let candidates = vec![
            "100000000000001@lid".to_string(),
            "15550002222@s.whatsapp.net".to_string(),
        ];
        assert!(
            policy
                .check_chat_read_candidates("100000000000001@lid", &candidates)
                .is_ok()
        );
        assert!(
            policy
                .check_write_candidates(Some("100000000000001@lid"), &candidates)
                .is_ok()
        );

        let unmapped = vec!["100000000000999@lid".to_string()];
        assert!(
            policy
                .check_chat_read_candidates("100000000000999@lid", &unmapped)
                .is_err()
        );
        assert!(
            policy
                .check_write_candidates(Some("100000000000999@lid"), &unmapped)
                .is_err()
        );
    }

    #[test]
    fn pending_send_store_is_single_use() {
        let store = PendingSendStore::new();
        let draft = store.stage(
            "send_message",
            "15550001111@s.whatsapp.net",
            "Hola",
            PendingSendAction::SendText {
                recipient: "15550001111".to_string(),
                message: "Hola".to_string(),
                reply_to_message_id: None,
                mentions: vec![],
                typing_seconds: 0,
            },
        );
        assert_eq!(draft.status, "confirmation_required");
        assert!(store.take(&draft.confirm_token).is_ok());
        assert!(store.take(&draft.confirm_token).is_err());
    }

    #[test]
    fn constant_time_eq_matches_exact_secrets_only() {
        assert!(constant_time_eq("secret-token-123", "secret-token-123"));
        assert!(!constant_time_eq("secret-token-123", "secret-token-124"));
        assert!(!constant_time_eq("secret-token-123", "secret-token-12"));
        assert!(!constant_time_eq("secret-token-123", "secret-token-1234"));
        assert!(!constant_time_eq("secret-token-123", ""));
    }
}
