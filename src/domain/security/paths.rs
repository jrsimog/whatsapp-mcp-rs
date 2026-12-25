//! Filesystem sandboxing, sensitive credential path denylists, media retention pruning,
//! and exclusive OS session-lock management.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration as StdDuration, SystemTime};

use ring::rand::SystemRandom;
use uuid::Uuid;

use super::DEFAULT_MAX_MEDIA_MB;
use crate::error::{AppError, AppResult};

struct TempSecretFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempSecretFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempSecretFileGuard {
    fn drop(&mut self) {
        if self.armed {
            drop(std::fs::remove_file(&self.path));
        }
    }
}

/// Enforces `0700` directory permissions on Unix from initial creation so keys, messages, and tokens stay private.
pub fn enforce_private_dir(path: &Path) -> AppResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)?;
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

pub(super) fn write_private_secret(path: &Path, value: &str) -> AppResult<()> {
    let parent_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent_dir.exists() {
        enforce_private_dir(parent_dir)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            AppError::Validation(format!("invalid secret file path '{}'", path.display()))
        })?;

    let suffix_hex = match ring::rand::generate::<[u8; 8]>(&SystemRandom::new()) {
        Ok(rand_bytes) => hex_bytes(&rand_bytes.expose()),
        Err(_) => Uuid::new_v4().simple().to_string(),
    };
    let tmp_path = parent_dir.join(format!(
        ".{file_name}.tmp.{}.{suffix_hex}",
        std::process::id()
    ));
    let mut guard = TempSecretFileGuard::new(tmp_path.clone());

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path)?;
    file.write_all(value.as_bytes())?;
    file.sync_all()?;
    drop(file);

    enforce_private_file(&tmp_path)?;
    std::fs::rename(&tmp_path, path)?;
    guard.disarm();
    enforce_private_file(path)
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn resolve_send_dirs(raw_dirs: Option<&str>) -> AppResult<Option<Vec<PathBuf>>> {
    let Some(raw) = raw_dirs.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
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
    Ok(if dirs.is_empty() { None } else { Some(dirs) })
}

pub(super) fn validate_send_file_path(
    media_path: &str,
    max_media_mb: Option<u64>,
    max_media_bytes: Option<u64>,
    store_dir: Option<&Path>,
    send_dirs: Option<&[PathBuf]>,
) -> AppResult<PathBuf> {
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

    let meta = std::fs::metadata(&canon).map_err(|e| {
        AppError::Validation(format!(
            "cannot inspect media file '{}': {e}",
            canon.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(AppError::Validation(format!(
            "media path is not a regular file: {}",
            canon.display()
        )));
    }
    if let Some(max_bytes) = max_media_bytes
        && meta.len() > max_bytes
    {
        let max_mb = max_media_mb.unwrap_or(DEFAULT_MAX_MEDIA_MB);
        return Err(AppError::Validation(format!(
            "media file size ({} bytes) exceeds configured --max-media-mb ({max_mb} MiB)",
            meta.len()
        )));
    }
    if let Some(blocked_store) = store_dir
        && canon.starts_with(blocked_store)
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
    if let Some(allowed_dirs) = send_dirs
        && !allowed_dirs.iter().any(|dir| canon.starts_with(dir))
    {
        return Err(AppError::Validation(format!(
            "security policy rejects '{}' because it is outside configured --send-dirs",
            canon.display()
        )));
    }

    Ok(canon)
}

const SENSITIVE_FILENAMES: &[&str] = &[
    ".api_token",
    ".ro_api_token",
    ".api_url",
    "session.db",
    "messages.db",
    "audit.jsonl",
    ".env",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "id_ed25519_sk",
    "id_ecdsa_sk",
    ".npmrc",
    ".pypirc",
    ".netrc",
    ".git-credentials",
];

const SENSITIVE_EXTENSIONS: &[&str] = &["wmv", "pem", "key", "p12", "pfx"];

const SENSITIVE_HOME_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".aws",
    ".kube",
    ".docker",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".config/gh",
    ".config/gcloud",
    ".config/whatsapp-mcp-rs",
];

/// Deletes regular files inside `media_dir` (including per-chat subdirectories) older than
/// `retention_days` (`0` disables pruning). Never follows symlinks.
pub fn prune_expired_media_files(media_dir: &Path, retention_days: u32) -> AppResult<usize> {
    if retention_days == 0 || !media_dir.exists() {
        return Ok(0);
    }
    let max_age = StdDuration::from_secs(u64::from(retention_days).saturating_mul(86_400));
    let now = SystemTime::now();
    prune_dir_depth(media_dir, now, max_age, 1)
}

fn prune_dir_depth(
    dir: &Path,
    now: SystemTime,
    max_age: StdDuration,
    remaining_depth: u8,
) -> AppResult<usize> {
    let mut removed = 0usize;
    let entries = std::fs::read_dir(dir)?;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() && remaining_depth > 0 {
            removed =
                removed.saturating_add(prune_dir_depth(&path, now, max_age, remaining_depth - 1)?);
            drop(std::fs::remove_dir(&path));
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if let Ok(age) = now.duration_since(modified)
            && age >= max_age
            && std::fs::remove_file(&path).is_ok()
        {
            removed = removed.saturating_add(1);
        }
    }
    Ok(removed)
}

/// Exclusive OS-level file lock (`store_dir/.session.lock`) preventing two daemon processes
/// from opening `session.db` concurrently and corrupting Signal ratchet state or causing `StreamReplaced`.
#[derive(Debug)]
pub struct SessionFileLock {
    file: File,
    path: PathBuf,
}

impl SessionFileLock {
    /// Acquires an exclusive non-blocking lock on `store_dir/.session.lock`.
    pub fn acquire(store_dir: &Path) -> AppResult<Self> {
        enforce_private_dir(store_dir)?;
        let path = store_dir.join(".session.lock");
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;
        enforce_private_file(&path)?;
        file.try_lock().map_err(|err| {
            AppError::Validation(format!(
                "another whatsapp-mcp-rs instance already holds session lock '{}' ({err}); stop the existing daemon before starting a second one",
                path.display()
            ))
        })?;
        drop(file.set_len(0));
        drop(writeln!(file, "{}", std::process::id()));
        drop(file.flush());
        Ok(Self { file, path })
    }

    /// Returns the filesystem path of the held `.session.lock` file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SessionFileLock {
    fn drop(&mut self) {
        drop(self.file.unlock());
    }
}

pub(super) fn is_sensitive_path(canon: &Path) -> bool {
    if let Some(name) = canon.file_name().and_then(|n| n.to_str()) {
        let lower_name = name.to_ascii_lowercase();
        if SENSITIVE_FILENAMES.contains(&lower_name.as_str())
            || lower_name.starts_with(".env.")
            || lower_name.starts_with("session.db-")
            || lower_name.starts_with("messages.db-")
            || lower_name.starts_with("audit.jsonl.")
        {
            return true;
        }
    }

    if let Some(ext) = canon.extension().and_then(|e| e.to_str()) {
        let lower_ext = ext.to_ascii_lowercase();
        if SENSITIVE_EXTENSIONS.contains(&lower_ext.as_str()) {
            return true;
        }
    }

    for blocked in ["/etc/shadow", "/etc/gshadow", "/etc/passwd"] {
        if canon == Path::new(blocked) {
            return true;
        }
    }

    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    {
        let home_canon = std::fs::canonicalize(&home).unwrap_or(home);
        for rel in SENSITIVE_HOME_DIRS {
            let target = home_canon.join(rel);
            let target_canon = std::fs::canonicalize(&target).unwrap_or(target);
            if canon.starts_with(&target_canon) {
                return true;
            }
        }
    }

    false
}
