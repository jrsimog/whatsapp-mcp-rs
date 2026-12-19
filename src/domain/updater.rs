//! Background staged auto-updater with mandatory SHA-256 verification and
//! explicit user-confirmed restart semantics.
//!
//! Design guarantees:
//! - Runs non-blocking checks and downloads in parallel while the MCP server and
//!   WhatsApp daemon remain 100% operational on the current version.
//! - Never replaces the running binary or restarts the process automatically.
//! - Stages verified binaries under `<store_dir>/.updates/v<version>/` and writes
//!   `<store_dir>/.updates/staged.json` so `get_health` and `check_update` can
//!   surface `restart_pending: true`.
//! - Only performs an atomic binary swap and graceful shutdown when the user
//!   explicitly calls `apply_update(confirm_restart: true)`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::process::Command;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::domain::security::{constant_time_eq, enforce_private_dir, enforce_private_file};
use crate::error::{AppError, AppResult};

pub const DEFAULT_GITHUB_RELEASE_API: &str =
    "https://api.github.com/repos/jrsimog/whatsapp-mcp-rs/releases/latest";

const STAGED_MANIFEST_FILE: &str = "staged.json";
const MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB hard cap

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    Downloading,
    ReadyToRestart,
    Applying,
    Error,
}

/// Persisted metadata for a downloaded, SHA-256-verified binary waiting for user-confirmed restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedUpdateManifest {
    pub current_version: String,
    pub staged_version: String,
    pub staged_binary_path: String,
    pub binary_sha256: String,
    pub archive_sha256: String,
    pub release_url: String,
    pub downloaded_at: DateTime<Utc>,
}

/// Snapshot exposed by `get_health`, `check_update`, `GET /api/health`, and `POST /api/update/check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStatus {
    pub state: UpdateState,
    pub current_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub available_version: Option<String>,
    pub restart_pending: bool,
    pub sha256_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged_binary_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<DateTime<Utc>>,
    pub message: String,
}

/// Result returned by `apply_update` / `POST /api/update/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateApplyResult {
    pub applied: bool,
    pub restart_scheduled: bool,
    pub requires_manual_install: bool,
    pub current_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_command: Option<String>,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseResponse {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubReleaseAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Manages non-blocking background update checks, SHA-256 verified staging, and
/// explicit user-confirmed atomic replacement.
#[derive(Clone)]
pub struct StagedUpdater {
    store_dir: PathBuf,
    current_version: String,
    release_api_url: String,
    in_flight: Arc<AtomicBool>,
    state: Arc<RwLock<UpdateStatus>>,
}

impl StagedUpdater {
    pub fn new(store_dir: PathBuf) -> Self {
        Self::with_config(
            store_dir,
            env!("CARGO_PKG_VERSION").to_string(),
            DEFAULT_GITHUB_RELEASE_API.to_string(),
        )
    }

    pub fn with_config(
        store_dir: PathBuf,
        current_version: String,
        release_api_url: String,
    ) -> Self {
        let initial = load_staged_manifest(&store_dir)
            .filter(|m| is_newer_semver(&current_version, &m.staged_version))
            .filter(|m| Path::new(&m.staged_binary_path).exists())
            .map(|m| UpdateStatus {
                state: UpdateState::ReadyToRestart,
                current_version: current_version.clone(),
                available_version: Some(m.staged_version.clone()),
                restart_pending: true,
                sha256_verified: true,
                staged_binary_path: Some(m.staged_binary_path),
                release_url: Some(m.release_url),
                checked_at: Some(m.downloaded_at),
                message: format!(
                    "Update v{} is downloaded, SHA-256 verified, and staged. Restart pending: current v{} stays active until the user explicitly confirms with apply_update(confirm_restart: true).",
                    m.staged_version, current_version
                ),
            })
            .unwrap_or_else(|| UpdateStatus {
                state: UpdateState::Idle,
                current_version: current_version.clone(),
                available_version: None,
                restart_pending: false,
                sha256_verified: false,
                staged_binary_path: None,
                release_url: None,
                checked_at: None,
                message: format!("Running v{current_version}; no pending update staged."),
            });

        Self {
            store_dir,
            current_version,
            release_api_url,
            in_flight: Arc::new(AtomicBool::new(false)),
            state: Arc::new(RwLock::new(initial)),
        }
    }

    /// Reads the current in-memory (or disk-staged) update status without blocking network I/O.
    pub fn status(&self) -> UpdateStatus {
        match self.state.read() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// Reads any valid staged update status directly from disk (used by stdio MCP clients
    /// inspecting the shared `store_dir` without holding the daemon's in-memory handle).
    pub fn read_status_from_disk(store_dir: &Path) -> Option<UpdateStatus> {
        let current = env!("CARGO_PKG_VERSION").to_string();
        let manifest = load_staged_manifest(store_dir)?;
        if !is_newer_semver(&current, &manifest.staged_version)
            || !Path::new(&manifest.staged_binary_path).exists()
        {
            return None;
        }
        Some(UpdateStatus {
            state: UpdateState::ReadyToRestart,
            current_version: current.clone(),
            available_version: Some(manifest.staged_version.clone()),
            restart_pending: true,
            sha256_verified: true,
            staged_binary_path: Some(manifest.staged_binary_path),
            release_url: Some(manifest.release_url),
            checked_at: Some(manifest.downloaded_at),
            message: format!(
                "Update v{} is downloaded, SHA-256 verified, and staged. Restart pending: current v{} stays active until the user explicitly confirms with apply_update(confirm_restart: true).",
                manifest.staged_version, current
            ),
        })
    }

    fn set_status(&self, status: UpdateStatus) {
        match self.state.write() {
            Ok(mut guard) => *guard = status,
            Err(poisoned) => *poisoned.into_inner() = status,
        }
    }

    /// Spawns a periodic non-blocking background watcher that checks and stages updates
    /// in parallel while the daemon serves live traffic. Never auto-restarts.
    pub fn spawn_background_watcher(
        &self,
        interval: Duration,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        let updater = self.clone();
        tokio::spawn(async move {
            // Brief startup delay so WhatsApp connection and SQLite warm-up get priority.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(12)) => {}
                _ = shutdown_rx.changed() => return,
            }
            loop {
                let _ = updater.check_and_stage_now().await;
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        });
    }

    /// Triggers an asynchronous check+stage in the background if one is not already running,
    /// returning immediately with the current snapshot.
    pub fn trigger_background_check(&self) -> UpdateStatus {
        let updater = self.clone();
        if !self.in_flight.load(Ordering::Acquire) {
            tokio::spawn(async move {
                let _ = updater.check_and_stage_now().await;
            });
        }
        self.status()
    }

    /// Performs a single-flight check against GitHub Releases and, if a newer version exists,
    /// downloads, verifies SHA-256, extracts, and stages the binary without touching the running process.
    pub async fn check_and_stage_now(&self) -> AppResult<UpdateStatus> {
        if self
            .in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(self.status());
        }
        let _guard = InFlightReset(&self.in_flight);

        // If a newer version is already staged and intact on disk, keep reporting ReadyToRestart
        // while still checking if an even newer release arrived.
        let prev = self.status();
        if !prev.restart_pending {
            self.set_status(UpdateStatus {
                state: UpdateState::Checking,
                checked_at: Some(Utc::now()),
                message: "Checking GitHub Releases for newer version...".to_string(),
                ..prev.clone()
            });
        }

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(format!("whatsapp-mcp-rs/{}", self.current_version))
            .build()
            .map_err(|e| AppError::Gateway(format!("updater HTTP client init failed: {e}")))?;

        let release: GithubReleaseResponse = match client.get(&self.release_api_url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.json().await {
                Ok(rel) => rel,
                Err(err) => {
                    let msg = format!("failed parsing release metadata: {err}");
                    warn!("{msg}");
                    if !prev.restart_pending {
                        self.set_status(UpdateStatus {
                            state: UpdateState::Error,
                            checked_at: Some(Utc::now()),
                            message: msg,
                            ..prev
                        });
                    }
                    return Ok(self.status());
                }
            },
            Ok(resp) => {
                let msg = format!("release check returned HTTP {}", resp.status());
                warn!("{msg}");
                if !prev.restart_pending {
                    self.set_status(UpdateStatus {
                        state: UpdateState::Error,
                        checked_at: Some(Utc::now()),
                        message: msg,
                        ..prev
                    });
                }
                return Ok(self.status());
            }
            Err(err) => {
                let msg = format!("release check network error: {err}");
                warn!("{msg}");
                if !prev.restart_pending {
                    self.set_status(UpdateStatus {
                        state: UpdateState::Error,
                        checked_at: Some(Utc::now()),
                        message: msg,
                        ..prev
                    });
                }
                return Ok(self.status());
            }
        };

        if release.draft || release.prerelease {
            let status = UpdateStatus {
                state: UpdateState::UpToDate,
                current_version: self.current_version.clone(),
                available_version: None,
                restart_pending: false,
                sha256_verified: false,
                staged_binary_path: None,
                release_url: Some(release.html_url),
                checked_at: Some(Utc::now()),
                message: format!("v{} is up to date.", self.current_version),
            };
            if !prev.restart_pending {
                self.set_status(status);
            }
            return Ok(self.status());
        }

        let latest_ver = normalize_version(&release.tag_name);
        if !is_newer_semver(&self.current_version, &latest_ver) {
            let status = UpdateStatus {
                state: UpdateState::UpToDate,
                current_version: self.current_version.clone(),
                available_version: Some(latest_ver.clone()),
                restart_pending: false,
                sha256_verified: false,
                staged_binary_path: None,
                release_url: Some(release.html_url),
                checked_at: Some(Utc::now()),
                message: format!(
                    "v{} is already up to date (latest: v{}).",
                    self.current_version, latest_ver
                ),
            };
            self.set_status(status.clone());
            return Ok(status);
        }

        // Already staged this exact version? Verify it still exists and skip re-downloading.
        if let Some(existing) = load_staged_manifest(&self.store_dir)
            && existing.staged_version == latest_ver
            && Path::new(&existing.staged_binary_path).exists()
            && verify_file_sha256(
                Path::new(&existing.staged_binary_path),
                &existing.binary_sha256,
            )
            .unwrap_or(false)
        {
            let status = UpdateStatus {
                state: UpdateState::ReadyToRestart,
                current_version: self.current_version.clone(),
                available_version: Some(latest_ver.clone()),
                restart_pending: true,
                sha256_verified: true,
                staged_binary_path: Some(existing.staged_binary_path),
                release_url: Some(existing.release_url),
                checked_at: Some(Utc::now()),
                message: format!(
                    "Update v{} is already downloaded, verified, and staged. Restart pending: current v{} remains active until you explicitly confirm with apply_update(confirm_restart: true).",
                    latest_ver, self.current_version
                ),
            };
            self.set_status(status.clone());
            return Ok(status);
        }

        let Some((archive_asset, sha_asset)) = select_platform_assets(&release.assets) else {
            let msg = format!(
                "New release v{latest_ver} found, but no matching prebuilt archive + .sha256 asset for this platform ({}-{}).",
                std::env::consts::ARCH,
                std::env::consts::OS
            );
            let status = UpdateStatus {
                state: UpdateState::Error,
                current_version: self.current_version.clone(),
                available_version: Some(latest_ver),
                restart_pending: false,
                sha256_verified: false,
                staged_binary_path: None,
                release_url: Some(release.html_url),
                checked_at: Some(Utc::now()),
                message: msg,
            };
            self.set_status(status.clone());
            return Ok(status);
        };

        if archive_asset.size > MAX_DOWNLOAD_BYTES {
            return Err(AppError::Validation(format!(
                "update asset '{}' exceeds 128 MiB safety limit",
                archive_asset.name
            )));
        }

        self.set_status(UpdateStatus {
            state: UpdateState::Downloading,
            current_version: self.current_version.clone(),
            available_version: Some(latest_ver.clone()),
            restart_pending: false,
            sha256_verified: false,
            staged_binary_path: None,
            release_url: Some(release.html_url.clone()),
            checked_at: Some(Utc::now()),
            message: format!(
                "Downloading and verifying v{} ({}) in background while v{} stays active...",
                latest_ver, archive_asset.name, self.current_version
            ),
        });

        let stage_result = self
            .download_verify_and_stage(
                &client,
                &latest_ver,
                &release.html_url,
                archive_asset,
                sha_asset,
            )
            .await;

        match stage_result {
            Ok(manifest) => {
                info!(
                    version = %manifest.staged_version,
                    path = %manifest.staged_binary_path,
                    "background update staged and SHA-256 verified; awaiting user-confirmed restart"
                );
                let status = UpdateStatus {
                    state: UpdateState::ReadyToRestart,
                    current_version: self.current_version.clone(),
                    available_version: Some(manifest.staged_version.clone()),
                    restart_pending: true,
                    sha256_verified: true,
                    staged_binary_path: Some(manifest.staged_binary_path),
                    release_url: Some(manifest.release_url),
                    checked_at: Some(Utc::now()),
                    message: format!(
                        "Update v{} downloaded, SHA-256 verified, and ready to apply. Restart pending: continuing on v{} until the user explicitly confirms with apply_update(confirm_restart: true).",
                        manifest.staged_version, self.current_version
                    ),
                };
                self.set_status(status.clone());
                Ok(status)
            }
            Err(err) => {
                warn!(error = %err, "background update staging failed");
                let status = UpdateStatus {
                    state: UpdateState::Error,
                    current_version: self.current_version.clone(),
                    available_version: Some(latest_ver),
                    restart_pending: false,
                    sha256_verified: false,
                    staged_binary_path: None,
                    release_url: Some(release.html_url),
                    checked_at: Some(Utc::now()),
                    message: format!(
                        "Failed staging update (continuing safely on v{}): {err}",
                        self.current_version
                    ),
                };
                self.set_status(status.clone());
                Ok(status)
            }
        }
    }

    async fn download_verify_and_stage(
        &self,
        client: &reqwest::Client,
        latest_ver: &str,
        release_url: &str,
        archive_asset: &GithubReleaseAsset,
        sha_asset: &GithubReleaseAsset,
    ) -> AppResult<StagedUpdateManifest> {
        let updates_root = self.store_dir.join(".updates");
        enforce_private_dir(&updates_root)?;
        let safe_ver = sanitize_version_segment(latest_ver)?;
        let version_dir = updates_root.join(format!("v{safe_ver}"));
        enforce_private_dir(&version_dir)?;
        let safe_asset_name = sanitize_asset_filename(&archive_asset.name)?;

        // 1. Download expected SHA-256 checksum text
        let sha_text = client
            .get(&sha_asset.browser_download_url)
            .send()
            .await
            .map_err(|e| AppError::Gateway(format!("failed downloading checksum: {e}")))?
            .error_for_status()
            .map_err(|e| AppError::Gateway(format!("checksum HTTP error: {e}")))?
            .text()
            .await
            .map_err(|e| AppError::Gateway(format!("failed reading checksum body: {e}")))?;
        let expected_sha = parse_sha256_hex(&sha_text)?;

        // 2. Download archive bytes (bounded)
        let bytes = client
            .get(&archive_asset.browser_download_url)
            .send()
            .await
            .map_err(|e| AppError::Gateway(format!("failed downloading update archive: {e}")))?
            .error_for_status()
            .map_err(|e| AppError::Gateway(format!("archive HTTP error: {e}")))?
            .bytes()
            .await
            .map_err(|e| AppError::Gateway(format!("failed reading archive bytes: {e}")))?;

        if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
            return Err(AppError::Validation(
                "downloaded update archive exceeded 128 MiB safety cap".to_string(),
            ));
        }

        // 3. Mandatory cryptographic SHA-256 verification before touching disk extraction
        let actual_sha = sha256_hex(&bytes);
        if !constant_time_eq(&actual_sha, &expected_sha) {
            return Err(AppError::Validation(format!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                archive_asset.name, expected_sha, actual_sha
            )));
        }

        let archive_path = version_dir.join(safe_asset_name);
        fs::write(&archive_path, &bytes)?;
        enforce_private_file(&archive_path)?;

        // 4. Extract binary cleanly into isolated staging directory (shell-free)
        let staged_binary = extract_staged_binary(&archive_path, &version_dir).await?;
        let _ = fs::remove_file(&archive_path);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&staged_binary, fs::Permissions::from_mode(0o755))?;
        }

        let bin_bytes = fs::read(&staged_binary)?;
        let binary_sha256 = sha256_hex(&bin_bytes);

        let manifest = StagedUpdateManifest {
            current_version: self.current_version.clone(),
            staged_version: latest_ver.to_string(),
            staged_binary_path: staged_binary.to_string_lossy().to_string(),
            binary_sha256,
            archive_sha256: actual_sha,
            release_url: release_url.to_string(),
            downloaded_at: Utc::now(),
        };

        let manifest_path = updates_root.join(STAGED_MANIFEST_FILE);
        let tmp_manifest = updates_root.join(format!("{STAGED_MANIFEST_FILE}.tmp"));
        let json = serde_json::to_vec_pretty(&manifest)
            .map_err(|e| AppError::Protocol(format!("failed serializing staged manifest: {e}")))?;
        fs::write(&tmp_manifest, json)?;
        enforce_private_file(&tmp_manifest)?;
        fs::rename(&tmp_manifest, &manifest_path)?;

        Ok(manifest)
    }

    /// Applies a previously staged update ONLY when `confirm_restart` is explicitly `true`.
    /// When `confirm_restart` is `false`, leaves the running version completely untouched.
    pub fn apply_staged(
        &self,
        confirm_restart: bool,
        target_binary_override: Option<&Path>,
        shutdown_tx: Option<&watch::Sender<bool>>,
    ) -> AppResult<UpdateApplyResult> {
        let Some(manifest) = load_staged_manifest(&self.store_dir) else {
            return Ok(UpdateApplyResult {
                applied: false,
                restart_scheduled: false,
                requires_manual_install: false,
                current_version: self.current_version.clone(),
                target_version: None,
                manual_command: None,
                message: format!(
                    "No staged update is ready. Currently running v{}.",
                    self.current_version
                ),
            });
        };

        if !confirm_restart {
            return Ok(UpdateApplyResult {
                applied: false,
                restart_scheduled: false,
                requires_manual_install: false,
                current_version: self.current_version.clone(),
                target_version: Some(manifest.staged_version.clone()),
                manual_command: None,
                message: format!(
                    "Update v{} is staged and SHA-256 verified, but confirm_restart is false. Continuing safely on v{} until the user explicitly requests the restart.",
                    manifest.staged_version, self.current_version
                ),
            });
        }

        let staged_path = PathBuf::from(&manifest.staged_binary_path);
        if !staged_path.exists() {
            return Err(AppError::NotFound(format!(
                "staged binary '{}' is missing; run check_update again",
                manifest.staged_binary_path
            )));
        }

        // Re-verify cryptographic SHA-256 immediately prior to atomic swap.
        if !verify_file_sha256(&staged_path, &manifest.binary_sha256)? {
            return Err(AppError::Validation(
                "staged binary failed pre-swap SHA-256 re-verification; aborting update"
                    .to_string(),
            ));
        }

        let target_exe = match target_binary_override {
            Some(p) => p.to_path_buf(),
            None => std::env::current_exe().map_err(|e| {
                AppError::Storage(format!("failed resolving current executable path: {e}"))
            })?,
        };

        self.set_status(UpdateStatus {
            state: UpdateState::Applying,
            current_version: self.current_version.clone(),
            available_version: Some(manifest.staged_version.clone()),
            restart_pending: true,
            sha256_verified: true,
            staged_binary_path: Some(manifest.staged_binary_path.clone()),
            release_url: Some(manifest.release_url.clone()),
            checked_at: Some(Utc::now()),
            message: format!("Applying verified update v{}...", manifest.staged_version),
        });

        match atomic_replace_binary(&staged_path, &target_exe) {
            Ok(()) => {
                let _ = fs::remove_file(self.store_dir.join(".updates").join(STAGED_MANIFEST_FILE));
                let restart_scheduled = if let Some(tx) = shutdown_tx {
                    let _ = tx.send(true);
                    true
                } else {
                    false
                };
                Ok(UpdateApplyResult {
                    applied: true,
                    restart_scheduled,
                    requires_manual_install: false,
                    current_version: self.current_version.clone(),
                    target_version: Some(manifest.staged_version.clone()),
                    manual_command: None,
                    message: if restart_scheduled {
                        format!(
                            "Atomically installed v{} to '{}' and triggered graceful daemon restart.",
                            manifest.staged_version,
                            target_exe.display()
                        )
                    } else {
                        format!(
                            "Atomically installed v{} to '{}'. Restart the daemon/client to start running v{}.",
                            manifest.staged_version,
                            target_exe.display(),
                            manifest.staged_version
                        )
                    },
                })
            }
            Err(AppError::Validation(reason)) if reason.contains("permission denied") => {
                let cmd = format!(
                    "sudo install -m 0755 '{}' '{}' && systemctl --user restart whatsapp-mcp-rs",
                    staged_path.display(),
                    target_exe.display()
                );
                // Restore ReadyToRestart status since the binary was not swapped.
                self.set_status(UpdateStatus {
                    state: UpdateState::ReadyToRestart,
                    current_version: self.current_version.clone(),
                    available_version: Some(manifest.staged_version.clone()),
                    restart_pending: true,
                    sha256_verified: true,
                    staged_binary_path: Some(manifest.staged_binary_path.clone()),
                    release_url: Some(manifest.release_url.clone()),
                    checked_at: Some(Utc::now()),
                    message: format!(
                        "Update v{} is verified and staged, but '{}' requires elevated permissions to replace. Continuing on v{}.",
                        manifest.staged_version,
                        target_exe.display(),
                        self.current_version
                    ),
                });
                Ok(UpdateApplyResult {
                    applied: false,
                    restart_scheduled: false,
                    requires_manual_install: true,
                    current_version: self.current_version.clone(),
                    target_version: Some(manifest.staged_version),
                    manual_command: Some(cmd),
                    message: format!(
                        "Cannot overwrite system-managed binary '{}' without elevated privileges; run the provided install command when ready.",
                        target_exe.display()
                    ),
                })
            }
            Err(err) => {
                let still_staged = staged_path.exists();
                self.set_status(UpdateStatus {
                    state: if still_staged {
                        UpdateState::ReadyToRestart
                    } else {
                        UpdateState::Error
                    },
                    current_version: self.current_version.clone(),
                    available_version: Some(manifest.staged_version),
                    restart_pending: still_staged,
                    sha256_verified: still_staged,
                    staged_binary_path: still_staged.then_some(manifest.staged_binary_path),
                    release_url: Some(manifest.release_url),
                    checked_at: Some(Utc::now()),
                    message: format!(
                        "Failed applying staged update (continuing safely on v{}): {err}",
                        self.current_version
                    ),
                });
                Err(err)
            }
        }
    }
}

struct InFlightReset<'a>(&'a AtomicBool);
impl Drop for InFlightReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn load_staged_manifest(store_dir: &Path) -> Option<StagedUpdateManifest> {
    let path = store_dir.join(".updates").join(STAGED_MANIFEST_FILE);
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

pub fn normalize_version(tag: &str) -> String {
    tag.trim().trim_start_matches(['v', 'V']).to_string()
}

/// Strict `major.minor.patch` semver comparator (returns `true` iff `candidate > current`).
pub fn is_newer_semver(current: &str, candidate: &str) -> bool {
    let parse = |v: &str| -> Option<(u64, u64, u64)> {
        let clean = normalize_version(v);
        // Ignore pre-release suffixes unless cleanly numeric
        if clean.contains('-') {
            return None;
        }
        let mut parts = clean.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some((major, minor, patch))
    };

    match (parse(current), parse(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

fn target_triple_suffix() -> Option<(&'static str, &'static str)> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some(("x86_64-unknown-linux-gnu", ".tar.gz")),
        ("linux", "aarch64") => Some(("aarch64-unknown-linux-gnu", ".tar.gz")),
        ("macos", "aarch64") => Some(("aarch64-apple-darwin", ".tar.gz")),
        ("macos", "x86_64") => Some(("x86_64-apple-darwin", ".tar.gz")),
        ("windows", "x86_64") => Some(("x86_64-pc-windows-msvc", ".zip")),
        _ => None,
    }
}

fn select_platform_assets(
    assets: &[GithubReleaseAsset],
) -> Option<(&GithubReleaseAsset, &GithubReleaseAsset)> {
    let (triple, ext) = target_triple_suffix()?;
    let suffix = format!("{triple}{ext}");
    let archive = assets.iter().find(|a| a.name.ends_with(&suffix))?;
    let sha_name = format!("{}.sha256", archive.name);
    let sha = assets.iter().find(|a| a.name == sha_name)?;
    Some((archive, sha))
}

fn parse_sha256_hex(raw: &str) -> AppResult<String> {
    let token = raw
        .split_whitespace()
        .next()
        .ok_or_else(|| AppError::Validation("empty sha256 checksum file".to_string()))?
        .to_ascii_lowercase();
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::Validation(
            "invalid sha256 checksum format in release asset".to_string(),
        ));
    }
    Ok(token)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn verify_file_sha256(path: &Path, expected_hex: &str) -> AppResult<bool> {
    let bytes = fs::read(path)?;
    let actual = sha256_hex(&bytes);
    Ok(constant_time_eq(&actual, expected_hex))
}

async fn extract_staged_binary(archive_path: &Path, dest_dir: &Path) -> AppResult<PathBuf> {
    let bin_name = if cfg!(windows) {
        "whatsapp-mcp-rs.exe"
    } else {
        "whatsapp-mcp-rs"
    };
    let name_str = archive_path.to_string_lossy();
    if name_str.ends_with(".tar.gz") {
        let status = Command::new("tar")
            .arg("-xzf")
            .arg(archive_path)
            .arg("-C")
            .arg(dest_dir)
            .status()
            .await
            .map_err(|e| AppError::Storage(format!("failed running tar to stage update: {e}")))?;
        if !status.success() {
            return Err(AppError::Storage(
                "tar failed extracting staged update archive".to_string(),
            ));
        }
    } else if name_str.ends_with(".zip") {
        let extracted_ok = if cfg!(windows) {
            let tar_ok = Command::new("tar")
                .arg("-xf")
                .arg(archive_path)
                .arg("-C")
                .arg(dest_dir)
                .status()
                .await
                .map(|s| s.success())
                .unwrap_or(false);
            if tar_ok {
                true
            } else {
                Command::new("powershell")
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "Expand-Archive -LiteralPath $env:WA_ZIP_SRC -DestinationPath $env:WA_ZIP_DST -Force",
                    ])
                    .env("WA_ZIP_SRC", archive_path)
                    .env("WA_ZIP_DST", dest_dir)
                    .status()
                    .await
                    .map(|s| s.success())
                    .unwrap_or(false)
            }
        } else {
            Command::new("unzip")
                .arg("-o")
                .arg("-q")
                .arg(archive_path)
                .arg("-d")
                .arg(dest_dir)
                .status()
                .await
                .map(|s| s.success())
                .unwrap_or(false)
        };
        if !extracted_ok {
            return Err(AppError::Storage(
                "failed extracting .zip staged update archive".to_string(),
            ));
        }
    } else {
        return Err(AppError::Validation(format!(
            "unsupported update archive format: {}",
            archive_path.display()
        )));
    }

    let extracted = dest_dir.join(bin_name);
    if !extracted.exists() {
        return Err(AppError::NotFound(format!(
            "extracted update archive did not contain '{bin_name}'"
        )));
    }
    Ok(extracted)
}

fn sanitize_asset_filename(raw: &str) -> AppResult<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
    {
        return Err(AppError::Validation(format!(
            "unsafe release asset filename '{raw}'"
        )));
    }
    let is_single = Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s == trimmed);
    if !is_single {
        return Err(AppError::Validation(format!(
            "unsafe release asset filename '{raw}'"
        )));
    }
    Ok(trimmed)
}

fn sanitize_version_segment(raw: &str) -> AppResult<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err(AppError::Validation(format!(
            "unsafe release version tag '{raw}'"
        )));
    }
    Ok(trimmed)
}

fn atomic_replace_binary(staged_binary: &Path, target_exe: &Path) -> AppResult<()> {
    let parent = target_exe.parent().ok_or_else(|| {
        AppError::Storage(format!(
            "cannot resolve parent directory for '{}'",
            target_exe.display()
        ))
    })?;
    let tmp_target = parent.join(format!(
        ".whatsapp-mcp-rs.update.{}.tmp",
        std::process::id()
    ));

    if let Err(err) = fs::copy(staged_binary, &tmp_target) {
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(AppError::Validation(format!(
                "permission denied writing to '{}'",
                parent.display()
            )));
        }
        return Err(AppError::Storage(format!(
            "failed copying staged binary to target directory: {err}"
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_target, fs::Permissions::from_mode(0o755));
    }

    if let Err(err) = fs::rename(&tmp_target, target_exe) {
        let _ = fs::remove_file(&tmp_target);
        if err.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(AppError::Validation(format!(
                "permission denied replacing '{}'",
                target_exe.display()
            )));
        }
        return Err(AppError::Storage(format!(
            "atomic binary rename failed: {err}"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::routing::get;
    use tempfile::TempDir;
    use tokio::net::TcpListener;

    #[test]
    fn semver_comparison_handles_upgrades_downgrades_and_prereleases() {
        assert!(is_newer_semver("0.4.0", "0.5.0"));
        assert!(is_newer_semver("v0.4.0", "v0.4.1"));
        assert!(is_newer_semver("0.9.9", "1.0.0"));
        assert!(!is_newer_semver("0.5.0", "0.5.0"));
        assert!(!is_newer_semver("0.5.0", "0.4.9"));
        assert!(!is_newer_semver("0.4.0", "0.5.0-rc1"));
    }

    #[tokio::test]
    async fn background_stage_verifies_sha256_waits_for_explicit_restart_and_swaps_atomically() {
        let dir = TempDir::new().unwrap();
        let store_dir = dir.path().join("store");
        fs::create_dir_all(&store_dir).unwrap();

        // Build a real release archive containing a synthetic binary matching the target OS.
        let src_dir = dir.path().join("pkg");
        fs::create_dir_all(&src_dir).unwrap();
        let bin_name = if cfg!(windows) {
            "whatsapp-mcp-rs.exe"
        } else {
            "whatsapp-mcp-rs"
        };
        let fake_new_bin = src_dir.join(bin_name);
        fs::write(&fake_new_bin, b"#!/bin/sh\necho whatsapp-mcp-rs 0.5.0\n").unwrap();

        let (triple, ext) = target_triple_suffix().unwrap();
        let asset_name = format!("whatsapp-mcp-rs-v0.5.0-{triple}{ext}");
        let archive_path = dir.path().join(&asset_name);
        let archive_ok = if ext == ".zip" {
            std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Compress-Archive -LiteralPath $env:WA_ZIP_SRC -DestinationPath $env:WA_ZIP_DST -Force",
                ])
                .env("WA_ZIP_SRC", &fake_new_bin)
                .env("WA_ZIP_DST", &archive_path)
                .status()
                .unwrap()
        } else {
            std::process::Command::new("tar")
                .args(["-C", src_dir.to_str().unwrap(), "-czf"])
                .arg(&archive_path)
                .arg(bin_name)
                .status()
                .unwrap()
        };
        assert!(archive_ok.success());

        let archive_bytes = fs::read(&archive_path).unwrap();
        let archive_sha = sha256_hex(&archive_bytes);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let release_json = serde_json::json!({
            "tag_name": "v0.5.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/jrsimog/whatsapp-mcp-rs/releases/tag/v0.5.0",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": format!("{base}/archive"),
                    "size": archive_bytes.len()
                },
                {
                    "name": format!("{asset_name}.sha256"),
                    "browser_download_url": format!("{base}/archive.sha256"),
                    "size": 90
                }
            ]
        });

        let sha_body = format!("{archive_sha}  {asset_name}\n");
        let app = Router::new()
            .route(
                "/latest",
                get({
                    let j = release_json.clone();
                    move || async move { axum::Json(j) }
                }),
            )
            .route(
                "/archive",
                get({
                    let b = archive_bytes.clone();
                    move || async move { b }
                }),
            )
            .route(
                "/archive.sha256",
                get(move || async move { sha_body.clone() }),
            );

        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let updater = StagedUpdater::with_config(
            store_dir.clone(),
            "0.4.0".to_string(),
            format!("{base}/latest"),
        );

        // 1. Background check downloads, verifies SHA-256, and stages without restarting.
        let status = updater.check_and_stage_now().await.unwrap();
        assert_eq!(
            status.state,
            UpdateState::ReadyToRestart,
            "unexpected status: {status:?}"
        );
        assert!(status.restart_pending);
        assert!(status.sha256_verified);
        assert_eq!(status.available_version.as_deref(), Some("0.5.0"));

        // 2. Simulated running target binary stays untouched while user has NOT confirmed restart.
        let running_bin_name = if cfg!(windows) {
            "running-whatsapp-mcp-rs.exe"
        } else {
            "running-whatsapp-mcp-rs"
        };
        let running_bin = dir.path().join(running_bin_name);
        fs::write(&running_bin, b"OLD_BINARY_0_4_0").unwrap();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let unconfirmed = updater
            .apply_staged(false, Some(&running_bin), Some(&shutdown_tx))
            .unwrap();
        assert!(!unconfirmed.applied);
        assert!(!unconfirmed.restart_scheduled);
        assert!(!*shutdown_rx.borrow());
        assert_eq!(fs::read(&running_bin).unwrap(), b"OLD_BINARY_0_4_0");

        // 3. Explicit user confirmation atomically swaps binary and triggers graceful restart.
        let confirmed = updater
            .apply_staged(true, Some(&running_bin), Some(&shutdown_tx))
            .unwrap();
        assert!(confirmed.applied);
        assert!(confirmed.restart_scheduled);
        assert!(*shutdown_rx.borrow());
        assert_eq!(
            fs::read(&running_bin).unwrap(),
            b"#!/bin/sh\necho whatsapp-mcp-rs 0.5.0\n"
        );

        server.abort();
    }

    #[tokio::test]
    async fn corrupted_sha256_is_rejected_without_staging() {
        let dir = TempDir::new().unwrap();
        let store_dir = dir.path().join("store");
        fs::create_dir_all(&store_dir).unwrap();

        let (triple, ext) = target_triple_suffix().unwrap();
        let asset_name = format!("whatsapp-mcp-rs-v0.5.0-{triple}{ext}");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let release_json = serde_json::json!({
            "tag_name": "v0.5.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://example.invalid/release",
            "assets": [
                {
                    "name": asset_name,
                    "browser_download_url": format!("{base}/archive"),
                    "size": 16
                },
                {
                    "name": format!("{asset_name}.sha256"),
                    "browser_download_url": format!("{base}/archive.sha256"),
                    "size": 80
                }
            ]
        });

        let bad_sha = "0000000000000000000000000000000000000000000000000000000000000000";
        let app = Router::new()
            .route(
                "/latest",
                get(move || async move { axum::Json(release_json) }),
            )
            .route("/archive", get(|| async { b"tampered-bytes!".to_vec() }))
            .route(
                "/archive.sha256",
                get(move || async move { format!("{bad_sha}  {asset_name}\n") }),
            );
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let updater = StagedUpdater::with_config(
            store_dir.clone(),
            "0.4.0".to_string(),
            format!("{base}/latest"),
        );
        let status = updater.check_and_stage_now().await.unwrap();
        assert_eq!(status.state, UpdateState::Error);
        assert!(!status.restart_pending);
        assert!(
            !store_dir
                .join(".updates")
                .join(STAGED_MANIFEST_FILE)
                .exists()
        );

        server.abort();
    }

    #[test]
    fn sanitize_asset_filename_rejects_traversal_and_separators() {
        assert!(sanitize_asset_filename("whatsapp-mcp-rs-v0.5.0-x86_64.tar.gz").is_ok());
        assert!(sanitize_asset_filename("../evil.tar.gz").is_err());
        assert!(sanitize_asset_filename("sub/dir/evil.tar.gz").is_err());
        assert!(sanitize_asset_filename("sub\\evil.zip").is_err());
        assert!(sanitize_asset_filename("..").is_err());
        assert!(sanitize_asset_filename("").is_err());
    }

    #[test]
    fn apply_staged_does_not_get_stuck_in_applying_when_target_dir_missing() {
        let dir = TempDir::new().unwrap();
        let store_dir = dir.path().join("store");
        let updates_dir = store_dir.join(".updates");
        let ver_dir = updates_dir.join("v0.5.0");
        fs::create_dir_all(&ver_dir).unwrap();

        let staged_bin = ver_dir.join("whatsapp-mcp-rs");
        fs::write(&staged_bin, b"new-binary-bytes").unwrap();
        let manifest = StagedUpdateManifest {
            current_version: "0.4.0".to_string(),
            staged_version: "0.5.0".to_string(),
            staged_binary_path: staged_bin.to_string_lossy().to_string(),
            binary_sha256: sha256_hex(b"new-binary-bytes"),
            archive_sha256: sha256_hex(b"archive"),
            release_url: "https://example.invalid/v0.5.0".to_string(),
            downloaded_at: Utc::now(),
        };
        fs::write(
            updates_dir.join(STAGED_MANIFEST_FILE),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        let updater = StagedUpdater::with_config(
            store_dir,
            "0.4.0".to_string(),
            "https://example.invalid/latest".to_string(),
        );
        let nonexistent_target = dir
            .path()
            .join("missing-parent-dir")
            .join("whatsapp-mcp-rs");
        let res = updater.apply_staged(true, Some(&nonexistent_target), None);
        assert!(res.is_err());
        assert_eq!(updater.status().state, UpdateState::ReadyToRestart);
        assert!(updater.status().restart_pending);
    }
}
