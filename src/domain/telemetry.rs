use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::domain::models::StoreStats;
use crate::domain::security::{enforce_private_dir, enforce_private_file};
use crate::error::AppResult;

/// Append-only structured JSONL audit log for mutating WhatsApp and security actions.
#[derive(Debug)]
pub struct AuditLogger {
    path: PathBuf,
    lock: Mutex<()>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub ts: DateTime<Utc>,
    pub actor: String,
    pub tool: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub outcome: String,
    pub latency_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl AuditLogger {
    /// Initializes an audit logger under `<store_dir>/audit.jsonl` with `0700`/`0600` perms.
    pub fn new(store_dir: &Path) -> AppResult<Self> {
        enforce_private_dir(store_dir)?;
        let path = store_dir.join("audit.jsonl");
        if path.exists() {
            enforce_private_file(&path)?;
        }
        Ok(Self {
            path,
            lock: Mutex::new(()),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends a single JSONL audit entry (never fails caller on disk issues unless unreadable).
    pub fn log(
        &self,
        actor: &str,
        tool: &str,
        target: Option<&str>,
        outcome: &str,
        latency_ms: f64,
        detail: Option<&str>,
    ) -> AppResult<()> {
        let entry = AuditEntry {
            ts: Utc::now(),
            actor: actor.to_string(),
            tool: tool.to_string(),
            target: target.map(str::to_string),
            outcome: outcome.to_string(),
            latency_ms: (latency_ms * 100.0).round() / 100.0,
            detail: detail.map(str::to_string),
        };
        let line = serde_json::to_string(&entry)
            .map_err(|e| crate::error::AppError::Storage(format!("audit serialize error: {e}")))?;

        let _guard = self.lock.lock().expect("audit log lock poisoned");
        let is_new = !self.path.exists();
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&self.path)?
        };
        #[cfg(not(unix))]
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;

        writeln!(file, "{line}")?;
        if is_new {
            let _ = enforce_private_file(&self.path);
        }
        Ok(())
    }

    /// Prunes entries older than `max_age_days` when the log grows beyond 5 MB (or `force = true`).
    pub fn prune_old_entries(&self, max_age_days: i64, force: bool) -> AppResult<usize> {
        let _guard = self.lock.lock().expect("audit log lock poisoned");
        if !self.path.exists() {
            return Ok(0);
        }
        if !force {
            let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
            if size < 5 * 1024 * 1024 {
                return Ok(0);
            }
        }

        let cutoff = Utc::now() - Duration::days(max_age_days.max(1));
        let file = std::fs::File::open(&self.path)?;
        let reader = BufReader::new(file);
        let mut kept = Vec::new();
        let mut removed = 0usize;

        for line in reader.lines() {
            let line = line?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match serde_json::from_str::<AuditEntry>(trimmed) {
                Ok(entry) if entry.ts >= cutoff => kept.push(trimmed.to_string()),
                Ok(_) => removed += 1,
                Err(_) => kept.push(trimmed.to_string()),
            }
        }

        if removed > 0 {
            let tmp_path = self.path.with_extension("jsonl.tmp");
            {
                let mut tmp = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&tmp_path)?;
                for l in &kept {
                    writeln!(tmp, "{l}")?;
                }
            }
            enforce_private_file(&tmp_path)?;
            std::fs::rename(&tmp_path, &self.path)?;
            enforce_private_file(&self.path)?;
        }
        Ok(removed)
    }
}

/// Real OS process memory/CPU metrics and SQLite/media store disk usage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemResourceSnapshot {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rss_kb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pss_kb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_dirty_kb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swap_kb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_time_ms: Option<u64>,
    pub messages_db_bytes: u64,
    pub messages_wal_bytes: u64,
    pub session_db_bytes: u64,
    pub audit_log_bytes: u64,
    pub media_dir_bytes: u64,
}

/// Per-tool latency and token/payload footprint statistics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolUsageStat {
    pub tool: String,
    pub calls: u64,
    pub errors: u64,
    pub avg_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub total_bytes: u64,
    pub est_tokens: u64,
}

/// Combined consumption, latency, and store summary returned by `whatsapp-mcp stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageSummary {
    pub window_hours: u64,
    pub total_calls: u64,
    pub total_errors: u64,
    pub total_response_bytes: u64,
    pub total_est_tokens: u64,
    pub by_tool: Vec<ToolUsageStat>,
    pub resources: SystemResourceSnapshot,
    pub store: StoreStats,
}

/// Collects live process resource consumption (on Linux via `/proc/self/*`) and disk footprint.
pub fn collect_process_stats(store_dir: &Path) -> SystemResourceSnapshot {
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut snap = SystemResourceSnapshot {
        pid: Some(std::process::id()),
        messages_db_bytes: file_len(&store_dir.join("messages.db")),
        messages_wal_bytes: file_len(&store_dir.join("messages.db-wal")),
        session_db_bytes: file_len(&store_dir.join("session.db")),
        audit_log_bytes: file_len(&store_dir.join("audit.jsonl")),
        media_dir_bytes: dir_bytes_recursive(&store_dir.join("media"), 4),
        ..Default::default()
    };

    #[cfg(target_os = "linux")]
    {
        if let Ok(smaps) = std::fs::read_to_string("/proc/self/smaps_rollup") {
            for line in smaps.lines() {
                if let Some((key, rest)) = line.split_once(':') {
                    let val = rest
                        .split_whitespace()
                        .next()
                        .and_then(|n| n.parse::<u64>().ok());
                    match key.trim() {
                        "Rss" => snap.rss_kb = val,
                        "Pss" => snap.pss_kb = val,
                        "Private_Dirty" => snap.private_dirty_kb = val,
                        "Swap" => snap.swap_kb = val,
                        _ => {}
                    }
                }
            }
        }

        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("Threads:") {
                    snap.threads = rest.trim().parse::<u64>().ok();
                    break;
                }
            }
        }

        if let Ok(stat) = std::fs::read_to_string("/proc/self/stat")
            && let Some(after_comm) = stat.rsplit_once(')')
        {
            // Fields after ")": state (0), ppid(1).. minflt(7).. majflt(9).. utime(11), stime(12)
            let fields: Vec<&str> = after_comm.1.split_whitespace().collect();
            if let (Some(u), Some(s)) = (
                fields.get(11).and_then(|v| v.parse::<u64>().ok()),
                fields.get(12).and_then(|v| v.parse::<u64>().ok()),
            ) {
                let ticks_per_sec = 100u64;
                snap.cpu_time_ms = Some((u + s).saturating_mul(1000) / ticks_per_sec);
            }
        }
    }

    snap
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn dir_bytes_recursive(path: &Path, max_depth: usize) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let entry_path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&entry_path) else {
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_file() {
            total = total.saturating_add(meta.len());
        } else if ft.is_dir() && max_depth > 0 {
            total = total.saturating_add(dir_bytes_recursive(&entry_path, max_depth - 1));
        }
    }
    total
}

/// Computes percentile from a sorted slice (`p` in `0.0..=1.0`).
pub fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p.clamp(0.0, 1.0)).round() as usize;
    ((sorted[idx.min(sorted.len() - 1)]) * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn audit_logger_writes_private_jsonl_and_collects_stats() {
        let dir = TempDir::new().unwrap();
        let store = dir.path().join("store");
        let logger = AuditLogger::new(&store).unwrap();
        logger
            .log(
                "mcp-stdio",
                "send_message",
                Some("15550002222@s.whatsapp.net"),
                "ok",
                12.345,
                None,
            )
            .unwrap();

        let content = std::fs::read_to_string(logger.path()).unwrap();
        let line = content.lines().next().unwrap();
        let parsed: AuditEntry = serde_json::from_str(line).unwrap();
        assert_eq!(parsed.tool, "send_message");
        assert_eq!(parsed.outcome, "ok");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(logger.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let nested_media_dir = store.join("media").join("15550002222_s.whatsapp.net");
        std::fs::create_dir_all(&nested_media_dir).unwrap();
        let media_file = nested_media_dir.join("m1_doc.pdf");
        std::fs::write(&media_file, b"%PDF-1.4 sample payload").unwrap();

        let stats = collect_process_stats(&store);
        assert!(stats.audit_log_bytes > 0);
        assert_eq!(
            stats.media_dir_bytes,
            b"%PDF-1.4 sample payload".len() as u64
        );
        assert!(stats.pid.is_some());
    }
}
