#![allow(clippy::unwrap_used)]

//! Contract tests for `whatsapp-mcp-rs` v0.5.1 core slice S1.

use std::str::FromStr;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use serde_json::Value;

use whatsapp_mcp_rs::config::{EffectiveQrMode, QrMode, has_graphical_session_from_env};
use whatsapp_mcp_rs::domain::auto_relink::{
    AutoRelinkAction, AutoRelinkPolicy, AutoRelinkState, SessionTermination,
};
use whatsapp_mcp_rs::domain::models::{
    ActionResult, DownloadResult, GroupInfo, HealthResponse, PresenceInfo, PresenceState,
    SendResult,
};
use whatsapp_mcp_rs::domain::presence::{
    MAX_PRESENCE_ENTRIES, PresenceCache, PresenceHub, PresenceWaitSecs, validate_presence_jid,
};
use whatsapp_mcp_rs::domain::protocol::{
    ConnectionStatus, HealthSnapshot, ProtocolHealth, VersionSource,
};
use whatsapp_mcp_rs::domain::telemetry::UsageSummary;
use whatsapp_mcp_rs::error::{AppError, AppResult};
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;

struct MinimalGateway;

fn stub<T>() -> AppResult<T> {
    Err(AppError::Gateway("stub".to_string()))
}

#[async_trait]
impl WhatsAppGateway for MinimalGateway {
    async fn health(&self) -> AppResult<HealthResponse> {
        stub()
    }
    async fn usage_stats(&self, _w: u64) -> AppResult<UsageSummary> {
        stub()
    }
    async fn send_text(
        &self,
        _r: &str,
        _m: &str,
        _rep: Option<&str>,
        _men: &[String],
        _t: u8,
    ) -> AppResult<SendResult> {
        stub()
    }
    async fn send_file(&self, _r: &str, _p: &str, _c: Option<&str>) -> AppResult<SendResult> {
        stub()
    }
    async fn send_audio(&self, _r: &str, _p: &str) -> AppResult<SendResult> {
        stub()
    }
    async fn send_poll(&self, _r: &str, _q: &str, _o: &[String], _s: u32) -> AppResult<SendResult> {
        stub()
    }
    async fn download_media(&self, _id: &str, _j: &str, _t: bool) -> AppResult<DownloadResult> {
        stub()
    }
    async fn react_message(
        &self,
        _j: &str,
        _id: &str,
        _e: &str,
        _s: Option<&str>,
        _me: bool,
    ) -> AppResult<ActionResult> {
        stub()
    }
    async fn edit_message(&self, _j: &str, _id: &str, _t: &str) -> AppResult<ActionResult> {
        stub()
    }
    async fn delete_message(
        &self,
        _j: &str,
        _id: &str,
        _s: Option<&str>,
    ) -> AppResult<ActionResult> {
        stub()
    }
    async fn forward_message(&self, _s: &str, _id: &str, _t: &str) -> AppResult<SendResult> {
        stub()
    }
    async fn mark_read(
        &self,
        _j: &str,
        _ids: &[String],
        _s: Option<&str>,
    ) -> AppResult<ActionResult> {
        stub()
    }
    async fn fetch_history(&self, _j: &str, _c: u32) -> AppResult<ActionResult> {
        stub()
    }
    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
        stub()
    }
}

#[test]
fn qr_mode_from_str_parses_auto_and_existing_modes_and_rejects_invalid() {
    assert_eq!(QrMode::from_str("auto").unwrap(), QrMode::Auto);
    assert_eq!(QrMode::from_str(" AUTO ").unwrap(), QrMode::Auto);
    assert_eq!(QrMode::parse("auto").unwrap(), QrMode::Auto);
    assert_eq!(QrMode::from_str("web").unwrap(), QrMode::Web);
    assert_eq!(QrMode::from_str("browser").unwrap(), QrMode::Web);
    assert_eq!(QrMode::from_str("terminal").unwrap(), QrMode::Terminal);
    assert_eq!(QrMode::from_str("tty").unwrap(), QrMode::Terminal);
    assert_eq!(QrMode::from_str("none").unwrap(), QrMode::None);
    assert_eq!(QrMode::from_str("off").unwrap(), QrMode::None);

    for bad in ["", "   ", "gui", "auto-web", "headless", "qr", "🤖"] {
        assert!(
            QrMode::from_str(bad).is_err(),
            "expected invalid qr mode for {bad:?}"
        );
    }
}

#[test]
fn qr_mode_resolve_with_gui_handles_all_variants() {
    assert_eq!(QrMode::Auto.resolve_with_gui(true), EffectiveQrMode::Web);
    assert_eq!(QrMode::Auto.resolve_with_gui(false), EffectiveQrMode::None);
    assert_eq!(QrMode::Web.resolve_with_gui(false), EffectiveQrMode::Web);
    assert_eq!(QrMode::Web.resolve_with_gui(true), EffectiveQrMode::Web);
    assert_eq!(
        QrMode::Terminal.resolve_with_gui(false),
        EffectiveQrMode::Terminal
    );
    assert_eq!(
        QrMode::Terminal.resolve_with_gui(true),
        EffectiveQrMode::Terminal
    );
    assert_eq!(QrMode::None.resolve_with_gui(true), EffectiveQrMode::None);
    assert_eq!(QrMode::None.resolve_with_gui(false), EffectiveQrMode::None);
}

#[cfg(target_os = "linux")]
#[test]
fn has_graphical_session_from_env_evaluates_display_and_ssh_without_mutating_env() {
    assert!(has_graphical_session_from_env(Some(":0"), None, None, None));
    assert!(has_graphical_session_from_env(
        None,
        Some("wayland-0"),
        None,
        None
    ));
    assert!(has_graphical_session_from_env(
        Some(":1"),
        Some("wayland-1"),
        None,
        None
    ));
    assert!(!has_graphical_session_from_env(
        Some(""),
        Some("   "),
        None,
        None
    ));
    assert!(!has_graphical_session_from_env(
        Some("\t\n"),
        None,
        None,
        None
    ));
    assert!(!has_graphical_session_from_env(None, None, None, None));
    assert!(!has_graphical_session_from_env(
        None,
        None,
        Some("192.168.1.10 54321 192.168.1.2 22"),
        Some("/dev/pts/0"),
    ));
    assert!(!has_graphical_session_from_env(
        Some(""),
        Some(""),
        Some("10.0.0.1 22 10.0.0.2 22"),
        None,
    ));
    assert!(!has_graphical_session_from_env(
        Some("  "),
        None,
        None,
        Some("/dev/pts/1")
    ));
}

#[test]
fn auto_relink_policy_enforces_read_only_and_cli_precedence() {
    for cli_override in [None, Some(true), Some(false)] {
        for mode in [
            EffectiveQrMode::Web,
            EffectiveQrMode::Terminal,
            EffectiveQrMode::None,
        ] {
            let policy = AutoRelinkPolicy::resolve(cli_override, mode, true);
            assert!(
                !policy.is_enabled(),
                "read_only must disable auto-relink for override={cli_override:?}, mode={mode:?}"
            );
        }
    }

    assert!(AutoRelinkPolicy::resolve(None, EffectiveQrMode::Web, false).is_enabled());
    assert!(!AutoRelinkPolicy::resolve(None, EffectiveQrMode::Terminal, false).is_enabled());
    assert!(!AutoRelinkPolicy::resolve(None, EffectiveQrMode::None, false).is_enabled());
    assert!(!AutoRelinkPolicy::resolve(Some(false), EffectiveQrMode::Web, false).is_enabled());
    assert!(AutoRelinkPolicy::resolve(Some(true), EffectiveQrMode::None, false).is_enabled());
    assert!(AutoRelinkPolicy::resolve(Some(true), EffectiveQrMode::Terminal, false).is_enabled());
}

#[test]
fn auto_relink_state_performs_one_shot_and_never_loops() {
    let enabled = AutoRelinkPolicy::resolve(Some(true), EffectiveQrMode::Web, false);
    let mut state = AutoRelinkState::new();
    assert_eq!(state, AutoRelinkState::Armed);

    let first = state.on_termination(SessionTermination::LoggedOutRevoked, enabled);
    assert_eq!(first, AutoRelinkAction::StartOneShotRelink);
    assert_eq!(state, AutoRelinkState::InProgress);

    let duplicate = state.on_termination(SessionTermination::LoggedOutRevoked, enabled);
    assert_ne!(duplicate, AutoRelinkAction::StartOneShotRelink);
    assert_eq!(state, AutoRelinkState::InProgress);

    assert_eq!(
        state.on_qr_exhausted(),
        AutoRelinkAction::ParkAwaitingManualRelink
    );
    assert_eq!(state, AutoRelinkState::ParkedAwaitingManualRelink);

    let second = state.on_termination(SessionTermination::LoggedOutRevoked, enabled);
    assert_eq!(second, AutoRelinkAction::ParkAwaitingManualRelink);
    assert_eq!(state, AutoRelinkState::ParkedAwaitingManualRelink);
}

#[test]
fn auto_relink_state_parks_immediately_when_policy_disabled() {
    let disabled = AutoRelinkPolicy::resolve(Some(false), EffectiveQrMode::Web, false);
    let mut state = AutoRelinkState::new();

    let action = state.on_termination(SessionTermination::LoggedOutRevoked, disabled);
    assert_eq!(action, AutoRelinkAction::ParkAwaitingManualRelink);
    assert_eq!(state, AutoRelinkState::ParkedAwaitingManualRelink);
}

#[test]
fn auto_relink_state_preserves_session_on_all_non_logout_terminations() {
    let enabled = AutoRelinkPolicy::resolve(Some(true), EffectiveQrMode::Web, false);
    let disabled = AutoRelinkPolicy::resolve(Some(false), EffectiveQrMode::Web, false);
    let preserved = [
        SessionTermination::TemporaryBan,
        SessionTermination::ClientOutdated,
        SessionTermination::StreamReplaced,
        SessionTermination::AccountLocked,
    ];

    for termination in preserved {
        for policy in [enabled, disabled] {
            let mut state = AutoRelinkState::new();
            assert_eq!(
                state.on_termination(termination, policy),
                AutoRelinkAction::StopTerminalPreserveSession,
                "must preserve session for {termination:?}"
            );
        }
    }
}

#[test]
fn auto_relink_state_rearms_after_connected_or_manual_relink() {
    let enabled = AutoRelinkPolicy::resolve(Some(true), EffectiveQrMode::Web, false);
    let mut state = AutoRelinkState::new();

    assert_eq!(
        state.on_termination(SessionTermination::LoggedOutRevoked, enabled),
        AutoRelinkAction::StartOneShotRelink
    );
    assert_eq!(
        state.on_qr_exhausted(),
        AutoRelinkAction::ParkAwaitingManualRelink
    );

    state.on_connected();
    assert_eq!(state, AutoRelinkState::Armed);
    assert_eq!(
        state.on_termination(SessionTermination::LoggedOutRevoked, enabled),
        AutoRelinkAction::StartOneShotRelink
    );
    assert_eq!(
        state.on_qr_exhausted(),
        AutoRelinkAction::ParkAwaitingManualRelink
    );

    state.on_manual_relink_started();
    assert_eq!(state, AutoRelinkState::Armed);
    assert_eq!(
        state.on_termination(SessionTermination::LoggedOutRevoked, enabled),
        AutoRelinkAction::StartOneShotRelink
    );
}

#[test]
fn connection_status_awaiting_relink_does_not_reconnect_and_serializes_snake_case() {
    assert!(!ConnectionStatus::AwaitingRelink.should_reconnect());
    let encoded = serde_json::to_string(&ConnectionStatus::AwaitingRelink).unwrap();
    assert_eq!(encoded, "\"awaiting_relink\"");
    let decoded: ConnectionStatus = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, ConnectionStatus::AwaitingRelink);
}

#[test]
fn protocol_health_mark_awaiting_relink_sets_status_clears_jid_and_records_error() {
    let health = ProtocolHealth::new(VersionSource::AutoSwJs);
    health.mark_connected(Some("15550001111@s.whatsapp.net".to_string()), false);
    health.mark_awaiting_relink("device revoked by phone");

    let snap = health.snapshot();
    assert_eq!(snap.status, ConnectionStatus::AwaitingRelink);
    assert!(!snap.status.should_reconnect());
    assert!(snap.connected_jid.is_none());
    assert_eq!(snap.last_error.as_deref(), Some("device revoked by phone"));
}

#[test]
fn health_snapshot_stealth_presence_roundtrips_and_stays_backwards_compatible() {
    let base = ProtocolHealth::new(VersionSource::AutoSwJs).snapshot();

    for value in [Some(true), Some(false)] {
        let mut snap = base.clone();
        snap.stealth_presence = value;
        let json = serde_json::to_value(&snap).unwrap();
        assert_eq!(json.get("stealth_presence").and_then(Value::as_bool), value);
        let decoded: HealthSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(decoded.stealth_presence, value);
    }

    let mut snap_none = base;
    snap_none.stealth_presence = None;
    let mut json_none = serde_json::to_value(&snap_none).unwrap();
    let obj = json_none.as_object_mut().unwrap();
    assert!(obj.get("stealth_presence").is_none());
    obj.remove("stealth_presence");
    let decoded_none: HealthSnapshot = serde_json::from_value(json_none).unwrap();
    assert_eq!(decoded_none.stealth_presence, None);
}

#[test]
fn presence_wait_secs_enforces_bounds_and_defaults_to_three() {
    assert_eq!(PresenceWaitSecs::default().as_secs(), 3);
    assert!(PresenceWaitSecs::try_from(0).is_err());
    assert!(PresenceWaitSecs::try_from(6).is_err());
    assert!(PresenceWaitSecs::try_from(7).is_err());
    assert!(PresenceWaitSecs::try_from(u32::MAX).is_err());

    for secs in 1..=5 {
        let parsed = PresenceWaitSecs::try_from(secs).unwrap();
        assert_eq!(parsed.as_secs(), secs);
    }
}

#[test]
fn presence_info_unknown_and_state_serialization() {
    assert_eq!(
        serde_json::to_string(&PresenceState::Available).unwrap(),
        "\"available\""
    );
    assert_eq!(
        serde_json::to_string(&PresenceState::Unavailable).unwrap(),
        "\"unavailable\""
    );
    assert_eq!(
        serde_json::to_string(&PresenceState::Unknown).unwrap(),
        "\"unknown\""
    );

    let info = PresenceInfo::unknown("15550001111@s.whatsapp.net", "stealth presence active");
    assert_eq!(info.jid, "15550001111@s.whatsapp.net");
    assert_eq!(info.status, PresenceState::Unknown);
    assert!(info.last_seen.is_none());
    assert!(!info.cached);
    assert_eq!(info.note.as_deref(), Some("stealth presence active"));

    let json = serde_json::to_value(&info).unwrap();
    assert_eq!(json.get("status").and_then(Value::as_str), Some("unknown"));
}

#[test]
fn presence_cache_respects_ttl_cooldown_capacity_and_clear() {
    let t0 = Instant::now();
    let ts = Utc::now();
    let jid = "15550001111@s.whatsapp.net";
    let other_jid = "15550002222@s.whatsapp.net";

    let mut cache = PresenceCache::new();
    assert_eq!(MAX_PRESENCE_ENTRIES, 512);
    assert!(!cache.should_skip_probe(jid, t0));

    cache.record(jid, PresenceState::Available, Some(ts), t0);
    let fresh = cache
        .get_fresh(jid, t0 + Duration::from_secs(10))
        .expect("entry within 20s TTL must be fresh");
    assert!(fresh.cached);
    assert_eq!(fresh.status, PresenceState::Available);
    assert_eq!(fresh.last_seen, Some(ts));
    assert!(cache.get_fresh(jid, t0 + Duration::from_secs(21)).is_none());

    cache.mark_probe_started(jid, t0);
    assert!(cache.should_skip_probe(jid, t0 + Duration::from_secs(10)));
    assert!(!cache.should_skip_probe(other_jid, t0 + Duration::from_secs(10)));
    assert!(!cache.should_skip_probe(jid, t0 + Duration::from_secs(21)));

    cache.clear();
    assert_eq!(cache.len(), 0);
    assert!(cache.get_fresh(jid, t0).is_none());
    assert!(!cache.should_skip_probe(jid, t0));

    for idx in 0..600u32 {
        let synthetic = format!("1555000{:04}@s.whatsapp.net", idx);
        cache.record(&synthetic, PresenceState::Unavailable, None, t0);
        cache.mark_probe_started(&synthetic, t0);
    }
    assert!(cache.len() <= MAX_PRESENCE_ENTRIES);
}

#[tokio::test]
async fn presence_hub_notifies_subscriber_with_normalized_jid_and_caches_snapshot() {
    let hub = PresenceHub::new();
    let mut rx = hub.subscribe_updates();
    let now = Instant::now();
    let ts = Utc::now();

    hub.record_event(
        " 15550001111:12@S.WHATSAPP.NET ",
        PresenceState::Available,
        Some(ts),
        now,
    );

    let notified = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("presence subscriber must wake promptly")
        .expect("broadcast channel must stay open");
    assert_eq!(notified, "15550001111@s.whatsapp.net");

    let fresh = hub
        .get_fresh("15550001111@s.whatsapp.net", now)
        .expect("hub must retain freshly recorded presence");
    assert_eq!(fresh.status, PresenceState::Available);
    assert_eq!(fresh.last_seen, Some(ts));
    assert!(fresh.cached);

    hub.record_event("not-a-jid-ñ", PresenceState::Unknown, None, now);
}

#[tokio::test]
async fn gateway_check_presence_default_returns_validation_or_unsupported_error() {
    let gw = MinimalGateway;
    let err = gw
        .check_presence("15550001111@s.whatsapp.net", PresenceWaitSecs::default())
        .await
        .expect_err("default check_presence must fail when unsupported");
    let message = err.to_string().to_ascii_lowercase();
    assert!(
        matches!(err, AppError::Validation(_))
            || message.contains("unsupported")
            || message.contains("not supported"),
        "unexpected error for default check_presence: {err:?}"
    );
}

#[test]
fn validate_presence_jid_strips_device_suffix_and_rejects_empty_user_and_groups() {
    assert_eq!(
        validate_presence_jid("56933334444:0@s.whatsapp.net").unwrap(),
        "56933334444@s.whatsapp.net"
    );
    assert_eq!(
        validate_presence_jid("333444555666:12@lid").unwrap(),
        "333444555666@lid"
    );
    for invalid in [":0@s.whatsapp.net", "12036300000@g.us", "12345@newsletter"] {
        assert!(
            validate_presence_jid(invalid).is_err(),
            "expected validation error for {invalid}"
        );
    }
}

#[test]
fn session_termination_preserves_session_is_exhaustive() {
    assert!(!SessionTermination::LoggedOutRevoked.preserves_session());
    for term in [
        SessionTermination::TemporaryBan,
        SessionTermination::ClientOutdated,
        SessionTermination::StreamReplaced,
        SessionTermination::AccountLocked,
    ] {
        assert!(
            term.preserves_session(),
            "expected preserve=true for {term:?}"
        );
    }
}

#[test]
fn protocol_health_logout_and_awaiting_relink_clear_connected_lid_and_account_locked_preserves_session_hint()
 {
    let health = ProtocolHealth::new(VersionSource::AutoSwJs);
    health.mark_connected(Some("111@s.whatsapp.net".to_string()), false);
    health.set_connected_lid(Some("222@lid".to_string()));
    health.mark_logged_out("device removed");
    let logged_out = health.snapshot();
    assert!(logged_out.connected_jid.is_none());
    assert!(logged_out.connected_lid.is_none());

    health.mark_connected(Some("111@s.whatsapp.net".to_string()), false);
    health.set_connected_lid(Some("222@lid".to_string()));
    health.mark_awaiting_relink("one-shot QR expired");
    let awaiting = health.snapshot();
    assert!(awaiting.connected_jid.is_none());
    assert!(awaiting.connected_lid.is_none());

    health.mark_connected(Some("111@s.whatsapp.net".to_string()), false);
    health.set_connected_lid(Some("222@lid".to_string()));
    health.mark_account_locked("403 account locked");
    let locked = health.snapshot();
    assert!(!locked.status.should_reconnect());
    assert!(locked.connected_jid.is_none());
    assert!(locked.connected_lid.is_none());
    let hint = locked
        .remediation_hint
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    assert!(
        !hint.contains("remove store/session.db") && !hint.contains("delete session.db"),
        "account_locked hint must not tell user to delete session.db: {hint}"
    );
    assert!(
        hint.contains("preserve") || hint.contains("official") || hint.contains("app"),
        "account_locked hint should advise preserving session / resolving in official app: {hint}"
    );
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn has_graphical_session_from_env_handles_desktop_os_and_ssh() {
    assert!(has_graphical_session_from_env(None, None, None, None));
    assert!(!has_graphical_session_from_env(
        None,
        None,
        Some("10.0.0.1 22 10.0.0.2 22"),
        None
    ));
    assert!(!has_graphical_session_from_env(
        None,
        None,
        None,
        Some("/dev/pts/0")
    ));
}

#[test]
fn presence_hub_try_start_probe_any_prevents_duplicate_probes_in_cooldown() {
    let hub = PresenceHub::new();
    let t0 = Instant::now();
    let candidates = vec![
        "56911112222@s.whatsapp.net".to_string(),
        "111222333444@lid".to_string(),
    ];
    let key = "56911112222@s.whatsapp.net";

    assert!(hub.try_start_probe_any(&candidates, key, t0));
    assert!(!hub.try_start_probe_any(&candidates, key, t0 + Duration::from_secs(5)));
    assert!(!hub.try_start_probe_any(
        &candidates,
        "111222333444@lid",
        t0 + Duration::from_secs(19)
    ));
    assert!(hub.try_start_probe_any(&candidates, key, t0 + Duration::from_secs(21)));
}
