//! Background staged auto-updater with mandatory SHA-256 verification and
//! explicit user-confirmed restart semantics.
//!
//! Design guarantees:
//! - Runs non-blocking checks and downloads in parallel while the MCP server and
//!   WhatsApp daemon remain 100% operational on the current version.
//! - Never replaces the running binary or restarts the process automatically.
//! - Stages verified binaries under `<store_dir>/.updates/v<version>/` and writes
//!   `<store_dir>/.updates/staged.json` so `get_health`, `check_update`, and MCP
//!   clients can surface `restart_pending: true` once per staged version.
//! - When a newer release supersedes an unapplied staged version, stages the
//!   newer release directly while preserving the prior verified binary on error,
//!   prevents version downgrades, and reclaims obsolete `.updates/v*` folders.
//! - Only performs an atomic binary swap and graceful shutdown when the user
//!   explicitly calls `apply_update(confirm_restart: true)`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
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
    disk_op_lock: Arc<Mutex<()>>,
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
        let initial = load_staged_manifest_for_current(&store_dir, &current_version)
            .map(|m| build_ready_status(&current_version, &m, None))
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
            disk_op_lock: Arc::new(Mutex::new(())),
            state: Arc::new(RwLock::new(initial)),
        }
    }

    fn lock_disk_ops(&self) -> MutexGuard<'_, ()> {
        match self.disk_op_lock.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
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
        let current = env!("CARGO_PKG_VERSION");
        let manifest = load_staged_manifest_for_current(store_dir, current)?;
        Some(build_ready_status(current, &manifest, None))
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

        let prev = self.status();
        let existing_valid = {
            let _disk_guard = self.lock_disk_ops();
            load_verified_staged_manifest(&self.store_dir, &self.current_version)
        };
        let has_valid_staged = existing_valid.is_some();
        if let Some(ref existing) = existing_valid {
            self.set_status(build_ready_status(&self.current_version, existing, None));
        } else if !prev.restart_pending {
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
                    if !has_valid_staged && !prev.restart_pending {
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
                if !has_valid_staged && !prev.restart_pending {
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
                if !has_valid_staged && !prev.restart_pending {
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
            if !has_valid_staged && !prev.restart_pending {
                self.set_status(status);
            }
            return Ok(self.status());
        }

        let latest_ver = normalize_version(&release.tag_name);
        if let Some(ref existing) = existing_valid
            && !is_newer_semver(&existing.staged_version, &latest_ver)
        {
            let custom_msg = (existing.staged_version != latest_ver).then(|| {
                format!(
                    "Update v{} is already staged and newer than release v{}. Restart pending: current v{} remains active until you explicitly confirm with apply_update(confirm_restart: true).",
                    existing.staged_version, latest_ver, self.current_version
                )
            });
            let status = build_ready_status(&self.current_version, existing, custom_msg);
            self.set_status(status.clone());
            return Ok(status);
        }

        if !is_newer_semver(&self.current_version, &latest_ver) {
            {
                let _disk_guard = self.lock_disk_ops();
                remove_stale_staged_manifest(&self.store_dir);
                cleanup_obsolete_staged_dirs(&self.store_dir, None);
            }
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

        let Some((archive_asset, sha_asset)) = select_platform_assets(&release.assets) else {
            let msg = format!(
                "New release v{latest_ver} found, but no matching prebuilt archive + .sha256 asset for this platform ({}-{}).",
                std::env::consts::ARCH,
                std::env::consts::OS
            );
            let status = match existing_valid {
                Some(ref existing) => build_ready_status(
                    &self.current_version,
                    existing,
                    Some(format!(
                        "{msg} Previously staged v{} remains ready for restart.",
                        existing.staged_version
                    )),
                ),
                None => UpdateStatus {
                    state: UpdateState::Error,
                    current_version: self.current_version.clone(),
                    available_version: Some(latest_ver),
                    restart_pending: false,
                    sha256_verified: false,
                    staged_binary_path: None,
                    release_url: Some(release.html_url),
                    checked_at: Some(Utc::now()),
                    message: msg,
                },
            };
            self.set_status(status.clone());
            return Ok(status);
        };

        if archive_asset.size > MAX_DOWNLOAD_BYTES {
            let reason = format!(
                "update asset '{}' exceeds 128 MiB safety limit",
                archive_asset.name
            );
            if let Some(ref existing) = existing_valid {
                let status = build_ready_status(
                    &self.current_version,
                    existing,
                    Some(format!(
                        "Failed staging v{latest_ver} ({reason}); previously staged v{} remains ready for restart.",
                        existing.staged_version
                    )),
                );
                self.set_status(status.clone());
                return Ok(status);
            }
            return Err(AppError::Validation(reason));
        }

        match existing_valid {
            Some(ref existing) => {
                self.set_status(build_ready_status(
                    &self.current_version,
                    existing,
                    Some(format!(
                        "Update v{} is staged and ready; downloading newer v{} ({}) in background while v{} stays active...",
                        existing.staged_version, latest_ver, archive_asset.name, self.current_version
                    )),
                ));
            }
            None => {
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
            }
        }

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
                let status = build_ready_status(
                    &self.current_version,
                    &manifest,
                    Some(format!(
                        "Update v{} downloaded, SHA-256 verified, and ready to apply. Restart pending: continuing on v{} until the user explicitly confirms with apply_update(confirm_restart: true).",
                        manifest.staged_version, self.current_version
                    )),
                );
                self.set_status(status.clone());
                Ok(status)
            }
            Err(err) => {
                warn!(error = %err, "background update staging failed");
                let status = match existing_valid {
                    Some(ref existing) => build_ready_status(
                        &self.current_version,
                        existing,
                        Some(format!(
                            "Failed staging v{latest_ver} ({err}); previously staged v{} remains verified and ready until apply_update(confirm_restart: true).",
                            existing.staged_version
                        )),
                    ),
                    None => UpdateStatus {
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
                    },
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
        let safe_dir_name = format!("v{safe_ver}");
        let version_dir = updates_root.join(&safe_dir_name);
        let safe_asset_name = sanitize_asset_filename(&archive_asset.name)?;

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

        let actual_sha = sha256_hex(&bytes);
        if !constant_time_eq(&actual_sha, &expected_sha) {
            return Err(AppError::Validation(format!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                archive_asset.name, expected_sha, actual_sha
            )));
        }

        enforce_private_dir(&version_dir)?;
        let stage_disk_result: AppResult<StagedUpdateManifest> = async {
            let archive_path = version_dir.join(safe_asset_name);
            fs::write(&archive_path, &bytes)?;
            enforce_private_file(&archive_path)?;

            let staged_binary = extract_staged_binary(&archive_path, &version_dir).await?;
            remove_file_best_effort(&archive_path);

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

            let json = serde_json::to_vec_pretty(&manifest).map_err(|e| {
                AppError::Protocol(format!("failed serializing staged manifest: {e}"))
            })?;

            {
                let _disk_guard = self.lock_disk_ops();
                if !staged_binary.exists() {
                    return Err(AppError::Storage(
                        "staged binary removed during concurrent apply".to_string(),
                    ));
                }
                let manifest_path = updates_root.join(STAGED_MANIFEST_FILE);
                let tmp_manifest = updates_root.join(format!("{STAGED_MANIFEST_FILE}.tmp"));
                fs::write(&tmp_manifest, json)?;
                enforce_private_file(&tmp_manifest)?;
                fs::rename(&tmp_manifest, &manifest_path)?;
                cleanup_obsolete_staged_dirs(&self.store_dir, Some(&safe_dir_name));
            }

            Ok(manifest)
        }
        .await;

        match stage_disk_result {
            Ok(manifest) => Ok(manifest),
            Err(err) => {
                let _disk_guard = self.lock_disk_ops();
                remove_dir_best_effort(&version_dir);
                Err(err)
            }
        }
    }

    /// Applies a previously staged update ONLY when `confirm_restart` is explicitly `true`.
    /// When `confirm_restart` is `false`, leaves the running version completely untouched.
    pub fn apply_staged(
        &self,
        confirm_restart: bool,
        target_binary_override: Option<&Path>,
        shutdown_tx: Option<&watch::Sender<bool>>,
    ) -> AppResult<UpdateApplyResult> {
        let _disk_guard = self.lock_disk_ops();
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
                remove_stale_staged_manifest(&self.store_dir);
                cleanup_obsolete_staged_dirs(&self.store_dir, None);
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

fn load_staged_manifest_for_current(
    store_dir: &Path,
    current_version: &str,
) -> Option<StagedUpdateManifest> {
    let manifest = load_staged_manifest(store_dir)?;
    if !is_newer_semver(current_version, &manifest.staged_version) {
        return None;
    }
    if !Path::new(&manifest.staged_binary_path).exists() {
        return None;
    }
    Some(manifest)
}

fn load_verified_staged_manifest(
    store_dir: &Path,
    current_version: &str,
) -> Option<StagedUpdateManifest> {
    let manifest = load_staged_manifest_for_current(store_dir, current_version)?;
    let intact = verify_file_sha256(
        Path::new(&manifest.staged_binary_path),
        &manifest.binary_sha256,
    )
    .unwrap_or(false);
    intact.then_some(manifest)
}

fn build_ready_status(
    current_version: &str,
    manifest: &StagedUpdateManifest,
    custom_message: Option<String>,
) -> UpdateStatus {
    let message = custom_message.unwrap_or_else(|| {
        format!(
            "Update v{} is downloaded, SHA-256 verified, and staged. Restart pending: current v{} stays active until the user explicitly confirms with apply_update(confirm_restart: true).",
            manifest.staged_version, current_version
        )
    });
    UpdateStatus {
        state: UpdateState::ReadyToRestart,
        current_version: current_version.to_string(),
        available_version: Some(manifest.staged_version.clone()),
        restart_pending: true,
        sha256_verified: true,
        staged_binary_path: Some(manifest.staged_binary_path.clone()),
        release_url: Some(manifest.release_url.clone()),
        checked_at: Some(manifest.downloaded_at),
        message,
    }
}

/// Formats a concise user-facing notice when a verified staged release is waiting for confirmation.
pub fn format_pending_update_notice(
    current_version: &str,
    available_version: &str,
    can_apply_via_mcp: bool,
) -> String {
    let cur = normalize_version(current_version);
    let avail = normalize_version(available_version);
    if can_apply_via_mcp {
        format!(
            "[whatsapp-mcp-rs update ready] v{avail} is downloaded and SHA-256 verified in background while v{cur} remains active. Inform the user that a restart is pending and apply only if they confirm via apply_update(confirm_restart: true)."
        )
    } else {
        format!(
            "[whatsapp-mcp-rs update ready] v{avail} is downloaded and SHA-256 verified in background while v{cur} remains active. Inform the user that a restart is pending and ask whether they want to apply it manually (run whatsapp-mcp-rs doctor or apply_update in non-read-only admin mode)."
        )
    }
}

fn remove_file_best_effort(path: &Path) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        warn!(path = %path.display(), error = %err, "failed removing temporary update file");
    }
}

fn remove_dir_best_effort(path: &Path) {
    if let Err(err) = fs::remove_dir_all(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        warn!(path = %path.display(), error = %err, "failed removing staged update directory");
    }
}

fn remove_stale_staged_manifest(store_dir: &Path) {
    let manifest_path = store_dir.join(".updates").join(STAGED_MANIFEST_FILE);
    remove_file_best_effort(&manifest_path);
}

fn cleanup_obsolete_staged_dirs(store_dir: &Path, keep_dir_name: Option<&str>) {
    let updates_root = store_dir.join(".updates");
    let Ok(entries) = fs::read_dir(&updates_root) else {
        return;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with('v') {
            continue;
        }
        if keep_dir_name == Some(name_str) {
            continue;
        }
        remove_dir_best_effort(&entry.path());
    }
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

    #[derive(Clone)]
    struct MockReleaseData {
        tag: String,
        asset_name: String,
        archive_bytes: Vec<u8>,
        sha_hex: String,
    }

    fn build_test_release_archive(
        scratch_dir: &Path,
        version: &str,
        payload: &[u8],
    ) -> MockReleaseData {
        let pkg_dir = scratch_dir.join(format!("pkg-v{version}"));
        fs::create_dir_all(&pkg_dir).unwrap();
        let bin_name = if cfg!(windows) {
            "whatsapp-mcp-rs.exe"
        } else {
            "whatsapp-mcp-rs"
        };
        let bin_path = pkg_dir.join(bin_name);
        fs::write(&bin_path, payload).unwrap();

        let (triple, ext) = target_triple_suffix().unwrap();
        let asset_name = format!("whatsapp-mcp-rs-v{version}-{triple}{ext}");
        let archive_path = scratch_dir.join(&asset_name);
        let status = if ext == ".zip" {
            std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Compress-Archive -LiteralPath $env:WA_ZIP_SRC -DestinationPath $env:WA_ZIP_DST -Force",
                ])
                .env("WA_ZIP_SRC", &bin_path)
                .env("WA_ZIP_DST", &archive_path)
                .status()
                .unwrap()
        } else {
            std::process::Command::new("tar")
                .args(["-C", pkg_dir.to_str().unwrap(), "-czf"])
                .arg(&archive_path)
                .arg(bin_name)
                .status()
                .unwrap()
        };
        assert!(status.success());

        let archive_bytes = fs::read(&archive_path).unwrap();
        let sha_hex = sha256_hex(&archive_bytes);
        MockReleaseData {
            tag: format!("v{version}"),
            asset_name,
            archive_bytes,
            sha_hex,
        }
    }

    async fn spawn_mutable_release_server(
        initial: MockReleaseData,
    ) -> (
        String,
        Arc<std::sync::Mutex<MockReleaseData>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let state = Arc::new(std::sync::Mutex::new(initial));

        let app = Router::new()
            .route(
                "/latest",
                get({
                    let state = Arc::clone(&state);
                    let base = base.clone();
                    move || async move {
                        let cur = state.lock().unwrap().clone();
                        axum::Json(serde_json::json!({
                            "tag_name": cur.tag,
                            "draft": false,
                            "prerelease": false,
                            "html_url": format!("https://example.invalid/releases/{}", cur.tag),
                            "assets": [
                                {
                                    "name": cur.asset_name,
                                    "browser_download_url": format!("{base}/archive"),
                                    "size": cur.archive_bytes.len()
                                },
                                {
                                    "name": format!("{}.sha256", cur.asset_name),
                                    "browser_download_url": format!("{base}/archive.sha256"),
                                    "size": 90
                                }
                            ]
                        }))
                    }
                }),
            )
            .route(
                "/archive",
                get({
                    let state = Arc::clone(&state);
                    move || async move { state.lock().unwrap().archive_bytes.clone() }
                }),
            )
            .route(
                "/archive.sha256",
                get({
                    let state = Arc::clone(&state);
                    move || async move {
                        let cur = state.lock().unwrap().clone();
                        format!("{}  {}\n", cur.sha_hex, cur.asset_name)
                    }
                }),
            );

        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (base, state, handle)
    }

    #[tokio::test]
    async fn newer_release_supersedes_unapplied_staged_update_and_cleans_old_dir() {
        let dir = TempDir::new().unwrap();
        let store_dir = dir.path().join("store");
        fs::create_dir_all(&store_dir).unwrap();

        let rel_05 = build_test_release_archive(dir.path(), "0.5.0", b"BINARY_0_5_0");
        let rel_06 = build_test_release_archive(dir.path(), "0.6.0", b"BINARY_0_6_0");
        let (base, state, server) = spawn_mutable_release_server(rel_05).await;

        let updater = StagedUpdater::with_config(
            store_dir.clone(),
            "0.4.0".to_string(),
            format!("{base}/latest"),
        );

        let st_05 = updater.check_and_stage_now().await.unwrap();
        assert_eq!(st_05.state, UpdateState::ReadyToRestart);
        assert!(st_05.restart_pending);
        assert_eq!(st_05.available_version.as_deref(), Some("0.5.0"));
        assert!(store_dir.join(".updates").join("v0.5.0").exists());

        *state.lock().unwrap() = rel_06;
        let st_06 = updater.check_and_stage_now().await.unwrap();
        assert_eq!(st_06.state, UpdateState::ReadyToRestart);
        assert!(st_06.restart_pending);
        assert!(st_06.sha256_verified);
        assert_eq!(st_06.available_version.as_deref(), Some("0.6.0"));
        assert!(!store_dir.join(".updates").join("v0.5.0").exists());
        assert!(store_dir.join(".updates").join("v0.6.0").exists());

        let running_bin = dir.path().join(if cfg!(windows) {
            "running-whatsapp-mcp-rs.exe"
        } else {
            "running-whatsapp-mcp-rs"
        });
        fs::write(&running_bin, b"BINARY_0_4_0").unwrap();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let applied = updater
            .apply_staged(true, Some(&running_bin), Some(&shutdown_tx))
            .unwrap();
        assert!(applied.applied);
        assert_eq!(applied.target_version.as_deref(), Some("0.6.0"));
        assert!(*shutdown_rx.borrow());
        assert_eq!(fs::read(&running_bin).unwrap(), b"BINARY_0_6_0");
        assert!(!store_dir.join(".updates").join("v0.6.0").exists());
        assert!(
            !store_dir
                .join(".updates")
                .join(STAGED_MANIFEST_FILE)
                .exists()
        );

        server.abort();
    }

    #[tokio::test]
    async fn failed_newer_release_preserves_previously_staged_update() {
        let dir = TempDir::new().unwrap();
        let store_dir = dir.path().join("store");
        fs::create_dir_all(&store_dir).unwrap();

        let rel_05 = build_test_release_archive(dir.path(), "0.5.0", b"BINARY_0_5_0");
        let mut bad_rel_06 = build_test_release_archive(dir.path(), "0.6.0", b"BINARY_0_6_0");
        bad_rel_06.sha_hex =
            "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".to_string();

        let (base, state, server) = spawn_mutable_release_server(rel_05).await;
        let updater = StagedUpdater::with_config(
            store_dir.clone(),
            "0.4.0".to_string(),
            format!("{base}/latest"),
        );

        let st_05 = updater.check_and_stage_now().await.unwrap();
        assert_eq!(st_05.available_version.as_deref(), Some("0.5.0"));

        *state.lock().unwrap() = bad_rel_06;
        let st_after_fail = updater.check_and_stage_now().await.unwrap();
        assert_eq!(st_after_fail.state, UpdateState::ReadyToRestart);
        assert!(st_after_fail.restart_pending);
        assert!(st_after_fail.sha256_verified);
        assert_eq!(st_after_fail.available_version.as_deref(), Some("0.5.0"));
        assert!(store_dir.join(".updates").join("v0.5.0").exists());
        assert!(!store_dir.join(".updates").join("v0.6.0").exists());

        let running_bin = dir.path().join(if cfg!(windows) {
            "running-whatsapp-mcp-rs.exe"
        } else {
            "running-whatsapp-mcp-rs"
        });
        fs::write(&running_bin, b"BINARY_0_4_0").unwrap();
        let applied = updater
            .apply_staged(true, Some(&running_bin), None)
            .unwrap();
        assert!(applied.applied);
        assert_eq!(applied.target_version.as_deref(), Some("0.5.0"));
        assert_eq!(fs::read(&running_bin).unwrap(), b"BINARY_0_5_0");

        server.abort();
    }

    #[tokio::test]
    async fn older_release_does_not_downgrade_already_staged_update() {
        let dir = TempDir::new().unwrap();
        let store_dir = dir.path().join("store");
        fs::create_dir_all(&store_dir).unwrap();

        let rel_06 = build_test_release_archive(dir.path(), "0.6.0", b"BINARY_0_6_0");
        let rel_051 = build_test_release_archive(dir.path(), "0.5.1", b"BINARY_0_5_1");
        let rel_04 = build_test_release_archive(dir.path(), "0.4.0", b"BINARY_0_4_0");
        let rel_039 = build_test_release_archive(dir.path(), "0.3.9", b"BINARY_0_3_9");

        let (base, state, server) = spawn_mutable_release_server(rel_06).await;
        let updater = StagedUpdater::with_config(
            store_dir.clone(),
            "0.4.0".to_string(),
            format!("{base}/latest"),
        );

        let st_06 = updater.check_and_stage_now().await.unwrap();
        assert_eq!(st_06.available_version.as_deref(), Some("0.6.0"));

        for rollback_rel in [rel_051, rel_04, rel_039] {
            let tag = rollback_rel.tag.clone();
            *state.lock().unwrap() = rollback_rel;
            let st_after = updater.check_and_stage_now().await.unwrap();
            assert_eq!(st_after.state, UpdateState::ReadyToRestart);
            assert!(st_after.restart_pending);
            assert_eq!(st_after.available_version.as_deref(), Some("0.6.0"));
            assert!(store_dir.join(".updates").join("v0.6.0").exists());
            assert!(
                store_dir
                    .join(".updates")
                    .join(STAGED_MANIFEST_FILE)
                    .exists()
            );
            assert!(!store_dir.join(".updates").join(&tag).exists());
        }

        let running_bin = dir.path().join(if cfg!(windows) {
            "running-whatsapp-mcp-rs.exe"
        } else {
            "running-whatsapp-mcp-rs"
        });
        fs::write(&running_bin, b"BINARY_0_4_0").unwrap();
        let applied = updater
            .apply_staged(true, Some(&running_bin), None)
            .unwrap();
        assert!(applied.applied);
        assert_eq!(applied.target_version.as_deref(), Some("0.6.0"));
        assert_eq!(fs::read(&running_bin).unwrap(), b"BINARY_0_6_0");

        server.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn publish_cleanup_waits_for_confirmed_apply_lock() {
        let dir = TempDir::new().unwrap();
        let store_dir = dir.path().join("store");
        fs::create_dir_all(&store_dir).unwrap();

        let rel_05 = build_test_release_archive(dir.path(), "0.5.0", b"BINARY_0_5_0");
        let rel_06 = build_test_release_archive(dir.path(), "0.6.0", b"BINARY_0_6_0");
        let (base, state, server) = spawn_mutable_release_server(rel_05).await;
        let updater = StagedUpdater::with_config(
            store_dir.clone(),
            "0.4.0".to_string(),
            format!("{base}/latest"),
        );

        let st_05 = updater.check_and_stage_now().await.unwrap();
        assert_eq!(st_05.available_version.as_deref(), Some("0.5.0"));
        assert!(store_dir.join(".updates").join("v0.5.0").exists());

        *state.lock().unwrap() = rel_06;
        let (locked_tx, locked_rx) = tokio::sync::oneshot::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let updater_lock = updater.clone();
        let holder = std::thread::spawn(move || {
            let _apply_guard = updater_lock.lock_disk_ops();
            let _ = locked_tx.send(());
            let _ = release_rx.recv();
        });
        locked_rx.await.unwrap();

        let updater_bg = updater.clone();
        let check_task = tokio::spawn(async move { updater_bg.check_and_stage_now().await });

        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(store_dir.join(".updates").join("v0.5.0").exists());
        assert!(
            store_dir
                .join(".updates")
                .join(STAGED_MANIFEST_FILE)
                .exists()
        );
        assert!(!store_dir.join(".updates").join("v0.6.0").exists());
        assert!(!check_task.is_finished());

        release_tx.send(()).unwrap();
        holder.join().unwrap();
        let st_06 = check_task.await.unwrap().unwrap();
        assert_eq!(st_06.state, UpdateState::ReadyToRestart);
        assert_eq!(st_06.available_version.as_deref(), Some("0.6.0"));
        assert!(!store_dir.join(".updates").join("v0.5.0").exists());
        assert!(store_dir.join(".updates").join("v0.6.0").exists());

        let running_bin = dir.path().join(if cfg!(windows) {
            "running-whatsapp-mcp-rs.exe"
        } else {
            "running-whatsapp-mcp-rs"
        });
        fs::write(&running_bin, b"BINARY_0_4_0").unwrap();
        let applied = updater
            .apply_staged(true, Some(&running_bin), None)
            .unwrap();
        assert!(applied.applied);
        assert_eq!(applied.target_version.as_deref(), Some("0.6.0"));
        assert_eq!(fs::read(&running_bin).unwrap(), b"BINARY_0_6_0");

        server.abort();
    }

    #[test]
    fn format_pending_update_notice_adapts_to_apply_tool_availability() {
        let admin_notice = format_pending_update_notice("v0.4.0", "0.5.0", true);
        assert!(admin_notice.contains("v0.5.0"));
        assert!(admin_notice.contains("v0.4.0"));
        assert!(admin_notice.contains("apply_update(confirm_restart: true)"));

        let readonly_notice = format_pending_update_notice("0.4.0", "v0.5.0", false);
        assert!(readonly_notice.contains("v0.5.0"));
        assert!(!readonly_notice.contains("confirm_restart: true"));
        assert!(readonly_notice.contains("non-read-only admin mode"));
    }
}
