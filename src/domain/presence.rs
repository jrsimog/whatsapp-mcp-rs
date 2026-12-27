//! In-memory bounded presence cache, wait-timeout newtype, and live update hub.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use tokio::sync::broadcast;

use crate::domain::jid::normalize_recipient;
use crate::domain::models::{PresenceInfo, PresenceState};
use crate::domain::protocol::ConnectionStatus;
use crate::error::{AppError, AppResult};

/// Maximum number of JID entries retained in memory by [`PresenceCache`].
pub const MAX_PRESENCE_ENTRIES: usize = 512;

/// Duration during which a recorded presence update is considered fresh.
pub const PRESENCE_TTL: Duration = Duration::from_secs(20);

/// Minimum cooldown between outbound presence probes for the same JID.
pub const PRESENCE_PROBE_COOLDOWN: Duration = Duration::from_secs(20);

/// Explanation returned when stealth presence suppresses active probing.
pub const STEALTH_PRESENCE_NOTE: &str = "Stealth presence is active; WhatsApp hides remote presence unless this device appears online (privacy reciprocity).";

const MIN_PRESENCE_WAIT_SECS: u32 = 1;
const MAX_PRESENCE_WAIT_SECS: u32 = 5;
const DEFAULT_PRESENCE_WAIT_SECS: u32 = 3;
const PRESENCE_BROADCAST_CAPACITY: usize = 64;

/// Bounded wait timeout in seconds (`1..=5`) for an on-demand presence probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PresenceWaitSecs(u32);

impl PresenceWaitSecs {
    pub const fn as_secs(self) -> u32 {
        self.0
    }

    pub const fn as_duration(self) -> Duration {
        Duration::from_secs(self.0 as u64)
    }
}

impl Default for PresenceWaitSecs {
    fn default() -> Self {
        Self(DEFAULT_PRESENCE_WAIT_SECS)
    }
}

impl TryFrom<u32> for PresenceWaitSecs {
    type Error = AppError;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        if (MIN_PRESENCE_WAIT_SECS..=MAX_PRESENCE_WAIT_SECS).contains(&value) {
            Ok(Self(value))
        } else {
            Err(AppError::Validation(format!(
                "presence wait_secs must be between {MIN_PRESENCE_WAIT_SECS} and {MAX_PRESENCE_WAIT_SECS}, got {value}"
            )))
        }
    }
}

/// Normalizes a JID for presence lookups by trimming whitespace, stripping `:device`, and lowercasing the server.
pub fn normalize_presence_jid(raw: &str) -> Cow<'_, str> {
    let trimmed = raw.trim();
    if let Some((user, server)) = trimmed.split_once('@') {
        let bare_user = user.split(':').next().unwrap_or(user).trim();
        let server_trimmed = server.trim();
        let has_upper = server_trimmed.bytes().any(|b| b.is_ascii_uppercase());
        if !has_upper && bare_user.len() + 1 + server_trimmed.len() == trimmed.len() {
            Cow::Borrowed(trimmed)
        } else {
            let server_lower = server_trimmed.to_ascii_lowercase();
            Cow::Owned(format!("{bare_user}@{server_lower}"))
        }
    } else {
        let bare = trimmed.split(':').next().unwrap_or(trimmed).trim();
        Cow::Borrowed(bare)
    }
}

/// Validates and normalizes an individual contact JID suitable for presence checks.
pub fn validate_presence_jid(raw_jid: &str) -> AppResult<String> {
    let recipient = normalize_recipient(raw_jid)?;
    let normalized = normalize_presence_jid(&recipient);
    let Some((user, server)) = normalized.split_once('@') else {
        return Err(AppError::Validation(format!(
            "invalid presence JID '{raw_jid}': missing server"
        )));
    };
    if user.is_empty() {
        return Err(AppError::Validation(format!(
            "invalid presence JID '{raw_jid}': missing user part"
        )));
    }
    if matches!(server, "g.us" | "newsletter" | "broadcast") {
        return Err(AppError::Validation(format!(
            "presence checks are only supported for individual contacts, got '{normalized}'"
        )));
    }
    Ok(normalized.into_owned())
}

#[derive(Debug, Clone)]
struct CachedPresence {
    status: PresenceState,
    last_seen: Option<DateTime<Utc>>,
    updated_at: Instant,
    seq: u64,
}

#[derive(Debug, Clone, Copy)]
struct ProbeStamp {
    started_at: Instant,
    seq: u64,
}

/// Bounded in-memory cache of contact presence updates and probe cooldown stamps.
#[derive(Debug, Default)]
pub struct PresenceCache {
    entries: HashMap<String, CachedPresence>,
    probe_cooldowns: HashMap<String, ProbeStamp>,
    next_seq: u64,
}

impl PresenceCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.probe_cooldowns.clear();
        self.next_seq = 0;
    }

    /// Stores a presence update for `jid` and returns the normalized cache key.
    pub fn record(
        &mut self,
        jid: &str,
        status: PresenceState,
        last_seen: Option<DateTime<Utc>>,
        now: Instant,
    ) -> String {
        let key = normalize_presence_jid(jid).into_owned();
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_PRESENCE_ENTRIES {
            self.evict_entries_for_insert(now);
        }
        let seq = self.alloc_seq();
        self.entries.insert(
            key.clone(),
            CachedPresence {
                status,
                last_seen,
                updated_at: now,
                seq,
            },
        );
        key
    }

    /// Returns cached presence if it exists and is within [`PRESENCE_TTL`] at `now`.
    pub fn get_fresh(&self, jid: &str, now: Instant) -> Option<PresenceInfo> {
        let key = normalize_presence_jid(jid);
        let entry = self.entries.get(key.as_ref())?;
        if now.saturating_duration_since(entry.updated_at) <= PRESENCE_TTL {
            Some(PresenceInfo {
                jid: key.into_owned(),
                status: entry.status,
                last_seen: entry.last_seen,
                cached: true,
                note: None,
            })
        } else {
            None
        }
    }

    /// Returns the freshest cached presence matching any candidate JID within [`PRESENCE_TTL`].
    pub fn get_fresh_any(&self, jids: &[String], now: Instant) -> Option<PresenceInfo> {
        let mut best: Option<(Cow<'_, str>, &CachedPresence)> = None;
        for raw in jids {
            let key = normalize_presence_jid(raw);
            if let Some(entry) = self.entries.get(key.as_ref())
                && now.saturating_duration_since(entry.updated_at) <= PRESENCE_TTL
            {
                let is_newer = match &best {
                    None => true,
                    Some((_, current)) => {
                        (entry.updated_at, entry.seq) > (current.updated_at, current.seq)
                    }
                };
                if is_newer {
                    best = Some((key, entry));
                }
            }
        }
        best.map(|(jid, entry)| PresenceInfo {
            jid: jid.into_owned(),
            status: entry.status,
            last_seen: entry.last_seen,
            cached: true,
            note: None,
        })
    }

    /// Returns `true` when `jid` was probed within [`PRESENCE_PROBE_COOLDOWN`] at `now`.
    pub fn should_skip_probe(&self, jid: &str, now: Instant) -> bool {
        let key = normalize_presence_jid(jid);
        self.probe_cooldowns.get(key.as_ref()).is_some_and(|stamp| {
            now.saturating_duration_since(stamp.started_at) < PRESENCE_PROBE_COOLDOWN
        })
    }

    /// Marks the start of a presence probe for `jid` to enforce per-JID cooldown.
    pub fn mark_probe_started(&mut self, jid: &str, now: Instant) {
        let key = normalize_presence_jid(jid).into_owned();
        if !self.probe_cooldowns.contains_key(&key)
            && self.probe_cooldowns.len() >= MAX_PRESENCE_ENTRIES
        {
            self.evict_cooldowns_for_insert(now);
        }
        let seq = self.alloc_seq();
        self.probe_cooldowns.insert(
            key,
            ProbeStamp {
                started_at: now,
                seq,
            },
        );
    }

    /// Atomically checks cooldown across `jids` and `key`, starting a probe on `key` only if none are active.
    pub fn try_start_probe_any(&mut self, jids: &[String], key: &str, now: Instant) -> bool {
        if self.should_skip_probe(key, now)
            || jids
                .iter()
                .any(|candidate| self.should_skip_probe(candidate, now))
        {
            return false;
        }
        self.mark_probe_started(key, now);
        true
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        seq
    }

    fn evict_entries_for_insert(&mut self, now: Instant) {
        self.entries
            .retain(|_, v| now.saturating_duration_since(v.updated_at) <= PRESENCE_TTL);
        if self.entries.len() < MAX_PRESENCE_ENTRIES {
            return;
        }
        let oldest_key = self
            .entries
            .iter()
            .min_by_key(|(_, v)| (v.updated_at, v.seq))
            .map(|(k, _)| k.clone());
        if let Some(key) = oldest_key {
            self.entries.remove(&key);
        }
    }

    fn evict_cooldowns_for_insert(&mut self, now: Instant) {
        self.probe_cooldowns
            .retain(|_, v| now.saturating_duration_since(v.started_at) < PRESENCE_PROBE_COOLDOWN);
        if self.probe_cooldowns.len() < MAX_PRESENCE_ENTRIES {
            return;
        }
        let oldest_key = self
            .probe_cooldowns
            .iter()
            .min_by_key(|(_, v)| (v.started_at, v.seq))
            .map(|(k, _)| k.clone());
        if let Some(key) = oldest_key {
            self.probe_cooldowns.remove(&key);
        }
    }
}

/// Thread-safe presence cache paired with a broadcast channel for normalized JID update notifications.
#[derive(Debug, Clone)]
pub struct PresenceHub {
    cache: Arc<RwLock<PresenceCache>>,
    updates: broadcast::Sender<String>,
}

impl Default for PresenceHub {
    fn default() -> Self {
        Self::new()
    }
}

impl PresenceHub {
    pub fn new() -> Self {
        let (updates, _) = broadcast::channel(PRESENCE_BROADCAST_CAPACITY);
        Self {
            cache: Arc::new(RwLock::new(PresenceCache::new())),
            updates,
        }
    }

    pub fn subscribe_updates(&self) -> broadcast::Receiver<String> {
        self.updates.subscribe()
    }

    pub fn record_event(
        &self,
        jid: &str,
        status: PresenceState,
        last_seen: Option<DateTime<Utc>>,
        now: Instant,
    ) {
        let normalized = self.write_cache().record(jid, status, last_seen, now);
        drop(self.updates.send(normalized));
    }

    pub fn get_fresh(&self, jid: &str, now: Instant) -> Option<PresenceInfo> {
        self.read_cache().get_fresh(jid, now)
    }

    pub fn get_fresh_any(&self, jids: &[String], now: Instant) -> Option<PresenceInfo> {
        self.read_cache().get_fresh_any(jids, now)
    }

    pub fn should_skip_probe(&self, jid: &str, now: Instant) -> bool {
        self.read_cache().should_skip_probe(jid, now)
    }

    pub fn mark_probe_started(&self, jid: &str, now: Instant) {
        self.write_cache().mark_probe_started(jid, now);
    }

    /// Atomically reserves a probe slot for `key` if neither `key` nor any candidate in `jids` is in cooldown.
    pub fn try_start_probe_any(&self, jids: &[String], key: &str, now: Instant) -> bool {
        self.write_cache().try_start_probe_any(jids, key, now)
    }

    pub fn clear(&self) {
        self.write_cache().clear();
    }

    fn read_cache(&self) -> RwLockReadGuard<'_, PresenceCache> {
        self.cache.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_cache(&self) -> RwLockWriteGuard<'_, PresenceCache> {
        self.cache.write().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Applies zero-oracle timing and cooldown parity for a locked contact without
/// sending any network presence subscription.
pub async fn pace_locked_presence_response(
    cooldown_hub: &PresenceHub,
    candidates: &[String],
    normalized: &str,
    status: ConnectionStatus,
    wait_secs: PresenceWaitSecs,
) {
    if status != ConnectionStatus::Connected {
        return;
    }
    if cooldown_hub.try_start_probe_any(candidates, normalized, Instant::now()) {
        tokio::time::sleep(wait_secs.as_duration()).await;
    }
}
