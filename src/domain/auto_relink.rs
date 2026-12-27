//! Pure one-shot auto-relink policy and state machine for revoked WhatsApp sessions.

use crate::config::EffectiveQrMode;

/// Effective decision on whether logout/revocation triggers a single automatic relink attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoRelinkPolicy {
    Enabled,
    Disabled,
}

impl AutoRelinkPolicy {
    /// Resolves policy precedence: `read_only` always disables, then explicit CLI override, then GUI web mode.
    pub fn resolve(cli_override: Option<bool>, mode: EffectiveQrMode, read_only: bool) -> Self {
        if read_only {
            return Self::Disabled;
        }
        match cli_override {
            Some(true) => Self::Enabled,
            Some(false) => Self::Disabled,
            None => match mode {
                EffectiveQrMode::Web => Self::Enabled,
                EffectiveQrMode::Terminal | EffectiveQrMode::None => Self::Disabled,
            },
        }
    }

    pub const fn is_enabled(self) -> bool {
        match self {
            Self::Enabled => true,
            Self::Disabled => false,
        }
    }
}

/// Terminal session termination reason classified by [`AutoRelinkState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTermination {
    LoggedOutRevoked,
    TemporaryBan,
    ClientOutdated,
    StreamReplaced,
    AccountLocked,
}

impl SessionTermination {
    /// Returns `true` when the local `session.db` must be preserved for this termination reason.
    pub const fn preserves_session(self) -> bool {
        match self {
            Self::LoggedOutRevoked => false,
            Self::TemporaryBan
            | Self::ClientOutdated
            | Self::StreamReplaced
            | Self::AccountLocked => true,
        }
    }
}

/// Next action emitted by [`AutoRelinkState`] on termination or QR exhaustion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoRelinkAction {
    StartOneShotRelink,
    KeepWaiting,
    ParkAwaitingManualRelink,
    StopTerminalPreserveSession,
}

/// One-shot state machine ensuring auto-relink executes at most once per revoked session lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutoRelinkState {
    #[default]
    Armed,
    InProgress,
    ParkedAwaitingManualRelink,
}

impl AutoRelinkState {
    pub const fn new() -> Self {
        Self::Armed
    }

    /// Evaluates a session termination event and advances the state machine without looping.
    pub fn on_termination(
        &mut self,
        termination: SessionTermination,
        policy: AutoRelinkPolicy,
    ) -> AutoRelinkAction {
        match termination {
            SessionTermination::TemporaryBan
            | SessionTermination::ClientOutdated
            | SessionTermination::StreamReplaced
            | SessionTermination::AccountLocked => AutoRelinkAction::StopTerminalPreserveSession,
            SessionTermination::LoggedOutRevoked => match (*self, policy) {
                (Self::Armed, AutoRelinkPolicy::Enabled) => {
                    *self = Self::InProgress;
                    AutoRelinkAction::StartOneShotRelink
                }
                (Self::Armed, AutoRelinkPolicy::Disabled) => {
                    *self = Self::ParkedAwaitingManualRelink;
                    AutoRelinkAction::ParkAwaitingManualRelink
                }
                (Self::InProgress, AutoRelinkPolicy::Enabled | AutoRelinkPolicy::Disabled) => {
                    AutoRelinkAction::KeepWaiting
                }
                (
                    Self::ParkedAwaitingManualRelink,
                    AutoRelinkPolicy::Enabled | AutoRelinkPolicy::Disabled,
                ) => AutoRelinkAction::ParkAwaitingManualRelink,
            },
        }
    }

    /// Parks the session after QR pairing expires so the daemon awaits manual relink.
    pub fn on_qr_exhausted(&mut self) -> AutoRelinkAction {
        match *self {
            Self::Armed | Self::InProgress | Self::ParkedAwaitingManualRelink => {
                *self = Self::ParkedAwaitingManualRelink;
                AutoRelinkAction::ParkAwaitingManualRelink
            }
        }
    }

    /// Rearms the state machine after a healthy WhatsApp connection is established.
    pub fn on_connected(&mut self) {
        *self = Self::Armed;
    }

    /// Rearms the state machine when an operator explicitly starts a manual relink.
    pub fn on_manual_relink_started(&mut self) {
        *self = Self::Armed;
    }
}
