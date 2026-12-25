//! Anti-ban sliding-window rate caps, kill-switch, circuit breaker, and duplicate-send guard.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use ring::rand::SystemRandom;
use sha2::{Digest, Sha256};

use crate::domain::jid::normalize_recipient;
use crate::domain::models::OutboundSafetyStatus;
use crate::error::{AppError, AppResult};

const DEFAULT_CIRCUIT_BREAKER_STRIKES: u32 = 3;
const DEFAULT_CIRCUIT_BREAKER_COOLDOWN_SECS: u64 = 60;
const MAX_RECENT_COMMITTED_ENTRIES: usize = 1024;

#[derive(Debug)]
struct OutboundWindowState {
    minute_slots: VecDeque<(u64, Instant)>,
    day_slots: VecDeque<(u64, Instant)>,
    next_ticket_id: u64,
    consecutive_failures: u32,
    circuit_open_until: Option<Instant>,
}

/// Shared outbound anti-ban controller combining a runtime kill-switch, per-minute and per-day
/// sliding-window caps with transient-error slot refunds, a 3-strike circuit breaker, and human jitter.
#[derive(Debug)]
pub struct OutboundSafetyController {
    kill_switch: AtomicBool,
    max_per_minute: Option<u32>,
    max_per_day: Option<u32>,
    send_jitter_ms: Option<u64>,
    strike_threshold: u32,
    cooldown: StdDuration,
    state: Mutex<OutboundWindowState>,
}

impl Default for OutboundSafetyController {
    fn default() -> Self {
        Self::new(None, None, false, None)
    }
}

impl OutboundSafetyController {
    /// Creates a new outbound safety controller with optional rate caps, initial kill-switch state, and jitter.
    pub fn new(
        max_per_minute: Option<u32>,
        max_per_day: Option<u32>,
        kill_switch: bool,
        send_jitter_ms: Option<u64>,
    ) -> Self {
        Self {
            kill_switch: AtomicBool::new(kill_switch),
            max_per_minute: max_per_minute.filter(|&n| n > 0),
            max_per_day: max_per_day.filter(|&n| n > 0),
            send_jitter_ms: send_jitter_ms.filter(|&ms| ms > 0),
            strike_threshold: DEFAULT_CIRCUIT_BREAKER_STRIKES,
            cooldown: StdDuration::from_secs(DEFAULT_CIRCUIT_BREAKER_COOLDOWN_SECS),
            state: Mutex::new(OutboundWindowState {
                minute_slots: VecDeque::new(),
                day_slots: VecDeque::new(),
                next_ticket_id: 1,
                consecutive_failures: 0,
                circuit_open_until: None,
            }),
        }
    }

    /// Returns `true` when the runtime outbound kill-switch is engaged.
    pub fn is_kill_switch_enabled(&self) -> bool {
        self.kill_switch.load(Ordering::Acquire)
    }

    /// Engages or clears the runtime outbound kill-switch and resets any open circuit breaker when re-enabling.
    pub fn set_kill_switch(&self, enabled: bool) -> OutboundSafetyStatus {
        self.kill_switch.store(enabled, Ordering::Release);
        if !enabled {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.consecutive_failures = 0;
            guard.circuit_open_until = None;
        }
        self.status()
    }

    /// Computes a randomized bounded human-pacing delay in `[max_ms / 2 ..= max_ms]`.
    pub fn compute_jitter_delay(&self) -> Option<StdDuration> {
        let max_ms = self.send_jitter_ms?;
        let min_ms = (max_ms / 2).max(1);
        let span = max_ms.saturating_sub(min_ms).saturating_add(1);
        let delay_ms = match ring::rand::generate::<[u8; 8]>(&SystemRandom::new()) {
            Ok(rand_bytes) => min_ms.saturating_add(u64::from_le_bytes(rand_bytes.expose()) % span),
            Err(_) => min_ms,
        };
        Some(StdDuration::from_millis(delay_ms))
    }

    fn prune_windows(guard: &mut OutboundWindowState, now: Instant) {
        let min_window = StdDuration::from_secs(60);
        let day_window = StdDuration::from_secs(86_400);
        while let Some(&(_, front)) = guard.minute_slots.front() {
            if now.saturating_duration_since(front) >= min_window {
                guard.minute_slots.pop_front();
            } else {
                break;
            }
        }
        while let Some(&(_, front)) = guard.day_slots.front() {
            if now.saturating_duration_since(front) >= day_window {
                guard.day_slots.pop_front();
            } else {
                break;
            }
        }
        if let Some(until) = guard.circuit_open_until
            && now >= until
        {
            guard.circuit_open_until = None;
            guard.consecutive_failures = 0;
        }
    }

    /// Returns a live telemetry snapshot of the kill-switch, rate windows, and anti-ban circuit breaker.
    pub fn status(&self) -> OutboundSafetyStatus {
        let now = Instant::now();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_windows(&mut guard, now);
        let remaining = guard
            .circuit_open_until
            .map(|until| until.saturating_duration_since(now).as_secs().max(1));
        OutboundSafetyStatus {
            kill_switch_enabled: self.is_kill_switch_enabled(),
            circuit_breaker_open: remaining.is_some(),
            circuit_cooldown_remaining_secs: remaining,
            consecutive_gateway_failures: guard.consecutive_failures,
            sends_last_minute: guard.minute_slots.len(),
            max_sends_per_minute: self.max_per_minute,
            sends_last_24h: guard.day_slots.len(),
            max_sends_per_day: self.max_per_day,
            send_jitter_ms: self.send_jitter_ms,
        }
    }

    /// Reserves an outbound send slot, enforcing kill-switch, circuit breaker, per-minute cap, and daily cap.
    pub fn reserve(self: &Arc<Self>) -> AppResult<OutboundSendPermit> {
        if self.is_kill_switch_enabled() {
            return Err(AppError::Validation(
                "outbound_kill_switch_active: all outbound WhatsApp sends are currently paused"
                    .to_string(),
            ));
        }
        let now = Instant::now();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        Self::prune_windows(&mut guard, now);

        if let Some(until) = guard.circuit_open_until {
            let secs = until.saturating_duration_since(now).as_secs().max(1);
            return Err(AppError::Validation(format!(
                "anti_ban_circuit_open: outbound sends paused for {secs}s after consecutive gateway failures"
            )));
        }
        if let Some(max_min) = self.max_per_minute
            && guard.minute_slots.len() >= max_min as usize
        {
            return Err(AppError::Validation(format!(
                "outbound rate limit exceeded: max {max_min} sends per minute (anti-ban protection)"
            )));
        }
        if let Some(max_day) = self.max_per_day
            && guard.day_slots.len() >= max_day as usize
        {
            return Err(AppError::Validation(format!(
                "outbound daily cap exceeded: max {max_day} sends per 24h (anti-ban protection)"
            )));
        }

        let ticket = guard.next_ticket_id;
        guard.next_ticket_id = guard.next_ticket_id.saturating_add(1);
        guard.minute_slots.push_back((ticket, now));
        guard.day_slots.push_back((ticket, now));

        Ok(OutboundSendPermit {
            controller: Arc::clone(self),
            ticket,
            outcome: PermitOutcome::RefundOnly,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermitOutcome {
    Committed,
    RefundOnly,
    GatewayFailure,
}

/// RAII reservation for an outbound WhatsApp send. Refunds its rate-limit quota automatically
/// if dropped before [`OutboundSendPermit::mark_succeeded`] is called.
#[derive(Debug)]
pub struct OutboundSendPermit {
    controller: Arc<OutboundSafetyController>,
    ticket: u64,
    outcome: PermitOutcome,
}

impl OutboundSendPermit {
    /// Commits the rate-limit slot and resets the consecutive gateway-failure counter.
    pub fn mark_succeeded(mut self) {
        self.outcome = PermitOutcome::Committed;
    }

    /// Refunds the rate-limit slot and records a gateway failure toward the anti-ban circuit breaker.
    pub fn mark_gateway_failure(mut self) {
        self.outcome = PermitOutcome::GatewayFailure;
    }
}

impl Drop for OutboundSendPermit {
    fn drop(&mut self) {
        let mut guard = self
            .controller
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match self.outcome {
            PermitOutcome::Committed => {
                guard.consecutive_failures = 0;
                guard.circuit_open_until = None;
            }
            PermitOutcome::RefundOnly => {
                guard.minute_slots.retain(|(id, _)| *id != self.ticket);
                guard.day_slots.retain(|(id, _)| *id != self.ticket);
            }
            PermitOutcome::GatewayFailure => {
                guard.minute_slots.retain(|(id, _)| *id != self.ticket);
                guard.day_slots.retain(|(id, _)| *id != self.ticket);
                guard.consecutive_failures = guard.consecutive_failures.saturating_add(1);
                if guard.consecutive_failures >= self.controller.strike_threshold {
                    guard.circuit_open_until = Some(Instant::now() + self.controller.cooldown);
                }
            }
        }
    }
}

#[derive(Debug)]
struct MutationGuardState {
    in_flight: HashSet<String>,
    recent_committed: HashMap<String, Instant>,
}

/// Concurrency and duplicate-send guard shared across clones of a [`super::SecurityPolicy`].
#[derive(Debug)]
pub struct OutboundMutationGuard {
    dedup_window: Option<StdDuration>,
    state: Mutex<MutationGuardState>,
}

impl OutboundMutationGuard {
    /// Creates a new mutation guard with an optional duplicate-send cooldown window.
    pub fn new(dedup_window: Option<StdDuration>) -> Self {
        Self {
            dedup_window: dedup_window.filter(|d| !d.is_zero()),
            state: Mutex::new(MutationGuardState {
                in_flight: HashSet::new(),
                recent_committed: HashMap::new(),
            }),
        }
    }

    /// Computes a canonical SHA-256 fingerprint for `(action, normalized_target, payload)`.
    pub fn fingerprint(action: &str, target: &str, payload: &str) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let norm_target = normalize_recipient(target).unwrap_or_else(|_| target.trim().to_string());
        let mut hasher = Sha256::new();
        hasher.update(action.trim().as_bytes());
        hasher.update(b"\x1f");
        hasher.update(norm_target.as_bytes());
        hasher.update(b"\x1f");
        hasher.update(payload.trim().as_bytes());
        let digest = hasher.finalize();
        let mut hex = String::with_capacity(digest.len() * 2);
        for b in digest {
            hex.push(HEX[(b >> 4) as usize] as char);
            hex.push(HEX[(b & 0x0f) as usize] as char);
        }
        hex
    }

    /// Acquires an in-flight lock for the given mutation and rejects recent duplicates.
    pub fn try_begin(
        self: &Arc<Self>,
        action: &str,
        target: &str,
        payload: &str,
    ) -> AppResult<InFlightMutationGuard> {
        let key = Self::fingerprint(action, target, payload);
        let now = Instant::now();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(window) = self.dedup_window {
            guard
                .recent_committed
                .retain(|_, ts| now.saturating_duration_since(*ts) < window);
            if let Some(&prev) = guard.recent_committed.get(&key) {
                let remaining = window
                    .saturating_sub(now.saturating_duration_since(prev))
                    .as_secs()
                    .max(1);
                return Err(AppError::Validation(format!(
                    "duplicate_send_blocked: identical '{action}' to '{target}' was already sent recently (cooldown remaining: {remaining}s)"
                )));
            }
        }

        if !guard.in_flight.insert(key.clone()) {
            return Err(AppError::Validation(format!(
                "request_in_flight: identical '{action}' to '{target}' is already executing"
            )));
        }

        Ok(InFlightMutationGuard {
            owner: Arc::clone(self),
            key,
            committed: false,
        })
    }
}

/// RAII guard for an in-flight outbound mutation. Releases the in-flight key on drop; call
/// [`InFlightMutationGuard::mark_committed`] after a successful send to record dedup cooldown.
#[derive(Debug)]
pub struct InFlightMutationGuard {
    owner: Arc<OutboundMutationGuard>,
    key: String,
    committed: bool,
}

impl InFlightMutationGuard {
    /// Marks the outbound mutation as committed so its dedup cooldown is recorded upon drop.
    pub fn mark_committed(mut self) {
        self.committed = true;
    }
}

impl Drop for InFlightMutationGuard {
    fn drop(&mut self) {
        let mut guard = self.owner.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.in_flight.remove(&self.key);
        if self.committed
            && let Some(window) = self.owner.dedup_window
        {
            let now = Instant::now();
            guard
                .recent_committed
                .retain(|_, ts| now.saturating_duration_since(*ts) < window);
            if guard.recent_committed.len() >= MAX_RECENT_COMMITTED_ENTRIES
                && let Some(oldest_key) = guard
                    .recent_committed
                    .iter()
                    .min_by_key(|(_, ts)| **ts)
                    .map(|(k, _)| k.clone())
            {
                guard.recent_committed.remove(&oldest_key);
            }
            guard.recent_committed.insert(self.key.clone(), now);
        }
    }
}
