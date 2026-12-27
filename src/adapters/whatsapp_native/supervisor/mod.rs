//! Resilient session supervisor driving `whatsapp-rust` reconnects, one-shot auto-relink, and teardown.

mod helpers;

use std::sync::atomic::Ordering;

use tokio::sync::watch;
use tracing::{error, info, warn};
use whatsapp_rust::PqSignalPolicy;

pub(super) use helpers::AutoRelinkTracker;
#[cfg(not(test))]
use helpers::remove_session_db_files;
use helpers::{
    SupervisorRelinkHook, build_bot, build_event_context, fallback_logged_out_termination,
    log_bot_shutdown_report, log_shutdown_report, map_bot_outcome, notify_desktop_logged_out,
    prepare_session_backend, prune_media_if_enabled, wait_for_park_signal, write_tracker,
};
#[cfg(test)]
pub(super) use helpers::{WATCHED_EVENT_KINDS, remove_session_db_files};

use super::NativeWhatsAppAdapter;
use crate::domain::auto_relink::{AutoRelinkAction, AutoRelinkPolicy, SessionTermination};
use crate::domain::protocol::{BackoffPolicy, ConnectionStatus};
use crate::domain::security::SessionFileLock;
use crate::error::AppResult;

enum PostSessionStep {
    Stop,
    RestartImmediate,
    ParkAwaitingRelink,
    BackoffReconnect,
}

impl NativeWhatsAppAdapter {
    /// Runs the native `whatsapp-rust` bot in a supervised loop until shutdown or terminal state.
    pub async fn run_supervisor(&self, shutdown_rx: watch::Receiver<bool>) -> AppResult<()> {
        let lock = SessionFileLock::acquire(&self.config.store_dir)?;
        self.run_supervisor_with_lock(shutdown_rx, lock).await
    }

    /// Runs the supervised loop while holding a pre-acquired exclusive [`SessionFileLock`].
    pub async fn run_supervisor_with_lock(
        &self,
        mut shutdown_rx: watch::Receiver<bool>,
        _session_lock: SessionFileLock,
    ) -> AppResult<()> {
        self.health
            .set_stealth_presence(self.config.stealth_presence);
        let mut relink_rx = self.relink_tx.subscribe();
        let mut seen_relink = *relink_rx.borrow();
        let backoff = BackoffPolicy::default();
        let mut attempt: u32 = 0;

        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            self.clear_pending_termination();
            let outcome = self
                .run_single_session(&mut shutdown_rx, &mut relink_rx)
                .await;
            if self.consume_relink_request(&relink_rx, &mut seen_relink) {
                attempt = 0;
                continue;
            }
            match self.resolve_post_session_step(outcome, &mut attempt, &backoff) {
                PostSessionStep::Stop => break,
                PostSessionStep::RestartImmediate => {
                    attempt = 0;
                    continue;
                }
                PostSessionStep::ParkAwaitingRelink => {
                    notify_desktop_logged_out();
                    if self
                        .wait_logged_out_or_relink(
                            &mut shutdown_rx,
                            &mut relink_rx,
                            &mut seen_relink,
                        )
                        .await
                    {
                        attempt = 0;
                        continue;
                    }
                    break;
                }
                PostSessionStep::BackoffReconnect => {}
            }
            if self
                .sleep_or_interrupt(
                    backoff.delay_for(attempt),
                    &mut attempt,
                    &mut shutdown_rx,
                    &mut relink_rx,
                    &mut seen_relink,
                )
                .await
            {
                break;
            }
        }

        self.clear_active_calls();
        if let Some(client) = self.take_client() {
            log_shutdown_report(client.shutdown().await);
        }
        Ok(())
    }

    fn auto_relink_policy(&self) -> AutoRelinkPolicy {
        let attached_read_only = match self.security_policy.read() {
            Ok(guard) => guard.as_ref().is_some_and(|p| p.read_only),
            Err(poisoned) => poisoned.into_inner().as_ref().is_some_and(|p| p.read_only),
        };
        AutoRelinkPolicy::resolve(
            self.config.auto_relink_on_logout,
            self.config.qr_mode.resolve(),
            self.config.read_only || attached_read_only,
        )
    }

    fn clear_pending_termination(&self) {
        write_tracker(&self.auto_relink).pending_termination = None;
    }

    fn take_pending_termination(&self) -> Option<SessionTermination> {
        write_tracker(&self.auto_relink).pending_termination.take()
    }

    fn apply_termination(&self, term: SessionTermination) -> PostSessionStep {
        let policy = self.auto_relink_policy();
        let action = {
            let mut guard = write_tracker(&self.auto_relink);
            let act = guard.state.on_termination(term, policy);
            if act == AutoRelinkAction::KeepWaiting {
                let _ = guard.state.on_qr_exhausted();
                AutoRelinkAction::ParkAwaitingManualRelink
            } else {
                act
            }
        };
        match action {
            AutoRelinkAction::StartOneShotRelink => {
                info!(
                    ?term,
                    "auto-relink policy enabled; clearing session.db* for one-shot QR pairing"
                );
                self.clear_active_calls();
                self.presence.clear();
                remove_session_db_files(&self.config.session_db_path());
                self.pairing.reset_for_relink();
                self.health.mark_awaiting_qr();
                PostSessionStep::RestartImmediate
            }
            AutoRelinkAction::ParkAwaitingManualRelink => {
                if term == SessionTermination::LoggedOutRevoked {
                    self.presence.clear();
                }
                self.health.mark_awaiting_relink(
                    "Session logged out; awaiting manual relink via relink_session or POST /api/auth/relink.",
                );
                PostSessionStep::ParkAwaitingRelink
            }
            AutoRelinkAction::StopTerminalPreserveSession => {
                error!(
                    ?term,
                    hint = ?self.health.snapshot().remediation_hint,
                    "stopping automatic reconnect due to terminal protocol status; preserving session.db*"
                );
                PostSessionStep::Stop
            }
            AutoRelinkAction::KeepWaiting => PostSessionStep::ParkAwaitingRelink,
        }
    }

    fn consume_relink_request(
        &self,
        relink_rx: &watch::Receiver<u64>,
        seen_relink: &mut u64,
    ) -> bool {
        let latest = *relink_rx.borrow();
        if latest == *seen_relink {
            return false;
        }
        *seen_relink = latest;
        info!("in-process relink requested; clearing session.db* and restarting pairing");
        {
            let mut guard = write_tracker(&self.auto_relink);
            guard.state.on_manual_relink_started();
            guard.pending_termination = None;
        }
        self.clear_active_calls();
        self.presence.clear();
        remove_session_db_files(&self.config.session_db_path());
        self.pairing.reset_for_relink();
        self.health.mark_awaiting_qr();
        self.relink_pending.store(false, Ordering::Release);
        true
    }

    fn resolve_post_session_step(
        &self,
        outcome: AppResult<bool>,
        attempt: &mut u32,
        backoff: &BackoffPolicy,
    ) -> PostSessionStep {
        if matches!(outcome, Ok(true)) {
            return PostSessionStep::Stop;
        }
        if let Some(term) = self.take_pending_termination() {
            return self.apply_termination(term);
        }
        let snap = self.health.snapshot();
        if snap.status == ConnectionStatus::AwaitingRelink {
            return PostSessionStep::ParkAwaitingRelink;
        }
        if snap.status == ConnectionStatus::LoggedOut {
            let term = fallback_logged_out_termination(snap.last_error.as_deref());
            return self.apply_termination(term);
        }
        match outcome {
            Ok(false) | Ok(true) => *attempt = 0,
            Err(err) => {
                self.health.mark_reconnecting(err.to_string());
                warn!("whatsapp supervisor session ended with error: {err}");
            }
        }
        let status = self.health.snapshot().status;
        if !backoff.should_reconnect(status) {
            error!(
                status = ?status,
                hint = ?self.health.snapshot().remediation_hint,
                "stopping automatic reconnect due to terminal protocol status"
            );
            return PostSessionStep::Stop;
        }
        PostSessionStep::BackoffReconnect
    }

    async fn wait_logged_out_or_relink(
        &self,
        shutdown_rx: &mut watch::Receiver<bool>,
        relink_rx: &mut watch::Receiver<u64>,
        seen_relink: &mut u64,
    ) -> bool {
        info!(
            "waiting for in-process relink (POST /api/auth/relink or relink_session) or shutdown"
        );
        tokio::select! {
            _ = relink_rx.changed() => self.consume_relink_request(relink_rx, seen_relink),
            _ = shutdown_rx.changed() => {
                let _stop = *shutdown_rx.borrow();
                false
            }
        }
    }

    async fn sleep_or_interrupt(
        &self,
        delay: std::time::Duration,
        attempt: &mut u32,
        shutdown_rx: &mut watch::Receiver<bool>,
        relink_rx: &mut watch::Receiver<u64>,
        seen_relink: &mut u64,
    ) -> bool {
        let current_attempt = *attempt;
        *attempt = attempt.saturating_add(1);
        info!(
            attempt = current_attempt,
            delay_secs = delay.as_secs(),
            "scheduling whatsapp reconnect"
        );
        tokio::select! {
            _ = tokio::time::sleep(delay) => false,
            _ = relink_rx.changed() => {
                if self.consume_relink_request(relink_rx, seen_relink) {
                    *attempt = 0;
                }
                false
            }
            _ = shutdown_rx.changed() => *shutdown_rx.borrow(),
        }
    }

    async fn run_single_session(
        &self,
        shutdown_rx: &mut watch::Receiver<bool>,
        relink_rx: &mut watch::Receiver<u64>,
    ) -> AppResult<bool> {
        crate::domain::security::enforce_private_dir(&self.config.store_dir)?;
        prune_media_if_enabled(self).await;
        let backend = prepare_session_backend(self).await?;
        let event_ctx = build_event_context(self);
        let (park_tx, mut park_rx) = watch::channel(false);
        let relink_hook = SupervisorRelinkHook {
            auto_relink: self.auto_relink.clone(),
            presence: self.presence.clone(),
            health: self.health.clone(),
            park_tx,
        };
        let bot = build_bot(self, backend, event_ctx, relink_hook).await?;

        let client = bot.client();
        client.set_pq_signal_policy(PqSignalPolicy::FollowServer);
        self.set_client(Some(client.clone()));
        let mut handle = bot.spawn();

        let should_stop = tokio::select! {
            outcome = &mut handle => map_bot_outcome(outcome),
            _ = wait_for_park_signal(&mut park_rx) => {
                log_shutdown_report(client.shutdown().await);
                log_bot_shutdown_report(handle.shutdown().await);
                false
            }
            _ = relink_rx.changed() => {
                log_shutdown_report(client.shutdown().await);
                log_bot_shutdown_report(handle.shutdown().await);
                false
            }
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    log_shutdown_report(client.shutdown().await);
                    log_bot_shutdown_report(handle.shutdown().await);
                    true
                } else {
                    false
                }
            }
        };

        self.clear_active_calls();
        self.set_client(None);
        Ok(should_stop)
    }
}
