#![allow(clippy::unwrap_used)]

//! Contract tests for `whatsapp-mcp-rs` v0.5.1 surface slice S3 (HTTP, MCP, CLI).

use std::process::Command;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use chrono::{DateTime, TimeZone, Utc};
use rmcp::handler::server::wrapper::Parameters;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

use whatsapp_mcp_rs::config::ToolsetsFilter;
use whatsapp_mcp_rs::daemon::http_api::build_router_full;
use whatsapp_mcp_rs::domain::models::{
    ActionResult, DownloadResult, GroupInfo, HealthResponse, PresenceInfo, PresenceState,
    SendResult, StoreStats,
};
use whatsapp_mcp_rs::domain::pairing::PairingHub;
use whatsapp_mcp_rs::domain::presence::{PresenceWaitSecs, STEALTH_PRESENCE_NOTE};
use whatsapp_mcp_rs::domain::protocol::{ConnectionStatus, HealthSnapshot, VersionSource};
use whatsapp_mcp_rs::domain::security::SecurityPolicy;
use whatsapp_mcp_rs::domain::telemetry::UsageSummary;
use whatsapp_mcp_rs::error::{AppError, AppResult};
use whatsapp_mcp_rs::mcp::server::{CheckPresenceArgs, DiscoverToolsArgs, WhatsAppMcpServer};
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;
use whatsapp_mcp_rs::storage::sqlite::{SqliteMessageStore, UpsertChat};

const LOCKED_JID: &str = "56933334444@s.whatsapp.net";
const LOCKED_LID: &str = "333444555666@lid";
const MISSING_JID: &str = "56900009999@s.whatsapp.net";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_whatsapp-mcp-rs")
}

fn fixed_ts() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 27, 12, 0, 0).unwrap()
}

fn stub<T>() -> AppResult<T> {
    Err(AppError::Gateway("stub".to_string()))
}

struct PresenceMockGateway {
    stealth_presence: Option<bool>,
    nonexistent_jid: Option<String>,
    calls: Mutex<Vec<(String, u32)>>,
}

impl PresenceMockGateway {
    fn new(stealth_presence: Option<bool>, nonexistent_jid: Option<&str>) -> Self {
        Self {
            stealth_presence,
            nonexistent_jid: nonexistent_jid.map(str::to_string),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, u32)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl WhatsAppGateway for PresenceMockGateway {
    async fn health(&self) -> AppResult<HealthResponse> {
        Ok(HealthResponse {
            protocol: HealthSnapshot {
                status: ConnectionStatus::Connected,
                connected_jid: Some("15550001111@s.whatsapp.net".to_string()),
                connected_lid: None,
                version_source: VersionSource::AutoSwJs,
                wa_app_version: None,
                wa_version_fetched_at: None,
                pending_e2ee_retries: 0,
                app_version_fallback: false,
                reconnect_attempts: 0,
                started_at: fixed_ts(),
                last_connected_at: Some(fixed_ts()),
                last_event: Some("connected".to_string()),
                last_error: None,
                remediation_hint: None,
                uptime_seconds: 10,
                stealth_presence: self.stealth_presence,
            },
            store: StoreStats::default(),
            update_status: None,
            outbound_safety: None,
        })
    }

    async fn check_presence(
        &self,
        jid: &str,
        wait_secs: PresenceWaitSecs,
    ) -> AppResult<PresenceInfo> {
        self.calls
            .lock()
            .unwrap()
            .push((jid.to_string(), wait_secs.as_secs()));
        if self.nonexistent_jid.as_deref() == Some(jid) {
            let note = if self.stealth_presence == Some(true) {
                STEALTH_PRESENCE_NOTE
            } else {
                ""
            };
            return Ok(PresenceInfo::unknown(jid, note));
        }
        Ok(PresenceInfo {
            jid: jid.to_string(),
            status: PresenceState::Available,
            last_seen: Some(fixed_ts()),
            cached: false,
            note: None,
        })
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

fn build_http(
    dir: &TempDir,
    store: SqliteMessageStore,
    gw: Arc<PresenceMockGateway>,
    policy: SecurityPolicy,
) -> axum::Router {
    build_router_full(
        gw,
        Arc::new(PairingHub::new()),
        Some("admin-tok".to_string()),
        policy,
        Some(store),
        None,
        ToolsetsFilter::all(),
        dir.path().to_path_buf(),
        false,
    )
}

fn build_mcp(
    dir: &TempDir,
    store: SqliteMessageStore,
    gw: Arc<PresenceMockGateway>,
    policy: SecurityPolicy,
    toolsets: &str,
) -> WhatsAppMcpServer {
    WhatsAppMcpServer::new_with_options(
        store,
        gw,
        policy,
        ToolsetsFilter::parse(toolsets).unwrap(),
        None,
        "mcp-stdio".to_string(),
        dir.path().to_path_buf(),
    )
}

async fn post_presence(app: &axum::Router, token: &str, payload: Value) -> (StatusCode, String) {
    let req = Request::builder()
        .method("POST")
        .uri("/api/presence")
        .header("host", "127.0.0.1:18785")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1024 * 64).await.unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn seed_locked_chat_with_lid(store: &SqliteMessageStore) {
    store.upsert_lid_mapping(LOCKED_LID, LOCKED_JID).unwrap();
    store
        .upsert_chat(UpsertChat {
            jid: LOCKED_JID,
            name: Some("Hidden"),
            last_message_time: Some(fixed_ts()),
        })
        .unwrap();
    store.set_chat_locked(LOCKED_JID, true).unwrap();
}

fn normalize_oracle(body: &str, target_jid: &str) -> String {
    body.replace(target_jid, "<JID>")
}

#[tokio::test]
async fn http_presence_allowed_for_read_only_token_and_read_only_mode() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    let gw = Arc::new(PresenceMockGateway::new(Some(false), None));
    let policy = SecurityPolicy::new(true, None)
        .unwrap()
        .with_read_only_api_token(Some("ro-tok-123"));
    let app = build_http(&dir, store, gw.clone(), policy);

    let (status, body) = post_presence(
        &app,
        "ro-tok-123",
        json!({ "jid": "56911112222@s.whatsapp.net", "wait_seconds": 3 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unexpected body: {body}");
    let val: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(val["status"], "available");
    assert!(val.get("last_seen").is_some());
    assert_eq!(
        gw.calls(),
        vec![("56911112222@s.whatsapp.net".to_string(), 3)]
    );
}

#[tokio::test]
async fn http_presence_rejects_invalid_wait_and_group_or_newsletter_before_locks() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    let gw = Arc::new(PresenceMockGateway::new(Some(true), None));
    let app = build_http(&dir, store, gw.clone(), SecurityPolicy::default());

    for bad_payload in [
        json!({ "jid": "56911112222@s.whatsapp.net", "wait_seconds": 0 }),
        json!({ "jid": "56911112222@s.whatsapp.net", "wait_seconds": 6 }),
        json!({ "jid": "120363012345678901@g.us" }),
        json!({ "jid": "120363099999999999@newsletter" }),
    ] {
        let (status, body) = post_presence(&app, "admin-tok", bad_payload.clone()).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "payload={bad_payload} body={body}"
        );
    }
    assert!(gw.calls().is_empty());
}

#[tokio::test]
async fn http_presence_enforces_allow_chats_with_lid_expansion() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    store
        .upsert_lid_mapping("111222333444@lid", "56911112222@s.whatsapp.net")
        .unwrap();
    let gw = Arc::new(PresenceMockGateway::new(Some(false), None));
    let policy = SecurityPolicy::default()
        .with_allowed_chats(Some("56911112222@s.whatsapp.net"))
        .unwrap();
    let app = build_http(&dir, store, gw.clone(), policy);

    let (ok_status, _) =
        post_presence(&app, "admin-tok", json!({ "jid": "111222333444@lid" })).await;
    assert_eq!(ok_status, StatusCode::OK);

    let (deny_status, _) = post_presence(
        &app,
        "admin-tok",
        json!({ "jid": "56999990000@s.whatsapp.net" }),
    )
    .await;
    assert!(matches!(
        deny_status,
        StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST
    ));
    assert_eq!(gw.calls().len(), 1);
}

#[tokio::test]
async fn http_presence_is_strictly_zero_oracle_for_locked_chats_direct_and_lid() {
    for stealth in [Some(true), Some(false)] {
        let dir = TempDir::new().unwrap();
        let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
        seed_locked_chat_with_lid(&store);
        let gw = Arc::new(PresenceMockGateway::new(stealth, Some(MISSING_JID)));
        let app = build_http(&dir, store, gw.clone(), SecurityPolicy::default());

        let (s_locked, b_locked) =
            post_presence(&app, "admin-tok", json!({ "jid": LOCKED_JID })).await;
        let (s_lid, b_lid) = post_presence(&app, "admin-tok", json!({ "jid": LOCKED_LID })).await;
        let (s_missing, b_missing) =
            post_presence(&app, "admin-tok", json!({ "jid": MISSING_JID })).await;

        assert_eq!(
            (s_locked, s_lid, s_missing),
            (StatusCode::OK, StatusCode::OK, StatusCode::OK)
        );
        assert_eq!(
            normalize_oracle(&b_locked, LOCKED_JID),
            normalize_oracle(&b_missing, MISSING_JID),
            "stealth={stealth:?}"
        );
        assert_eq!(
            normalize_oracle(&b_lid, LOCKED_LID),
            normalize_oracle(&b_missing, MISSING_JID),
            "stealth={stealth:?}"
        );

        let parsed: Value = serde_json::from_str(&b_locked).unwrap();
        assert_eq!(parsed["status"], "unknown");
        assert!(parsed.get("last_seen").is_none());
        assert_eq!(parsed["cached"], false);
        let expected_note = if stealth == Some(true) {
            Some(STEALTH_PRESENCE_NOTE)
        } else {
            None
        };
        assert_eq!(parsed.get("note").and_then(Value::as_str), expected_note);
        assert!(
            gw.calls()
                .iter()
                .all(|(jid, _)| jid != LOCKED_JID && jid != LOCKED_LID)
        );
    }
}

#[test]
fn mcp_check_presence_toolset_membership_counts_and_read_only() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("mcp.db")).unwrap();
    let gw = Arc::new(PresenceMockGateway::new(Some(true), None));

    let default_srv = WhatsAppMcpServer::new(store.clone(), gw.clone());
    assert_eq!(default_srv.active_tools().len(), 52);
    assert!(
        !default_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "check_presence")
    );

    for preset in ["contacts", "social"] {
        let srv = build_mcp(
            &dir,
            store.clone(),
            gw.clone(),
            SecurityPolicy::default(),
            preset,
        );
        assert!(
            srv.active_tools()
                .iter()
                .any(|t| t.name == "check_presence")
        );
    }

    let all_srv = build_mcp(
        &dir,
        store.clone(),
        gw.clone(),
        SecurityPolicy::default(),
        "all",
    );
    assert_eq!(all_srv.active_tools().len(), 87);
    assert!(
        all_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "check_presence")
    );

    let mut confirm_policy = SecurityPolicy::default();
    confirm_policy.confirm_send = true;
    let all_confirm = build_mcp(&dir, store.clone(), gw.clone(), confirm_policy, "all");
    assert_eq!(all_confirm.active_tools().len(), 88);

    let ro_srv = build_mcp(
        &dir,
        store,
        gw,
        SecurityPolicy::new(true, None).unwrap(),
        "all",
    );
    assert!(
        ro_srv
            .active_tools()
            .iter()
            .any(|t| t.name == "check_presence")
    );
}

#[tokio::test]
async fn mcp_discover_tools_finds_check_presence_in_english_and_spanish() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("discover.db")).unwrap();
    let srv = WhatsAppMcpServer::new(store, Arc::new(PresenceMockGateway::new(Some(true), None)));

    for query in [
        "check if contact is online",
        "ver si esta en linea",
        "ultima vez",
    ] {
        let res = srv
            .discover_tools(Parameters(DiscoverToolsArgs {
                query: query.to_string(),
                toolset: None,
                include_disabled: Some(true),
                limit: Some(8),
            }))
            .await
            .unwrap();
        let body = res.content[0].as_text().unwrap().text.clone();
        let parsed: Value = serde_json::from_str(&body).unwrap();
        let matched = parsed["matches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "check_presence")
            .unwrap_or_else(|| panic!("check_presence missing for query={query:?}: {body}"));
        assert_eq!(matched["toolset"], "contacts");
        assert_eq!(matched["mutating"], false);
    }
}

#[tokio::test]
async fn mcp_check_presence_is_strictly_zero_oracle_direct_and_lid() {
    for stealth in [Some(true), Some(false)] {
        let dir = TempDir::new().unwrap();
        let store = SqliteMessageStore::open(&dir.path().join("oracle.db")).unwrap();
        seed_locked_chat_with_lid(&store);
        let gw = Arc::new(PresenceMockGateway::new(stealth, Some(MISSING_JID)));
        let srv = build_mcp(
            &dir,
            store,
            gw.clone(),
            SecurityPolicy::default(),
            "contacts",
        );

        let mut texts = Vec::new();
        for target in [LOCKED_JID, LOCKED_LID, MISSING_JID] {
            let res = srv
                .check_presence(Parameters(CheckPresenceArgs {
                    jid: target.to_string(),
                    wait_seconds: None,
                }))
                .await
                .unwrap();
            texts.push(normalize_oracle(
                &res.content[0].as_text().unwrap().text,
                target,
            ));
        }
        assert_eq!(texts[0], texts[2], "stealth={stealth:?}");
        assert_eq!(texts[1], texts[2], "stealth={stealth:?}");
        let parsed: Value = serde_json::from_str(&texts[0]).unwrap();
        let expected_note = if stealth == Some(true) {
            Some(STEALTH_PRESENCE_NOTE)
        } else {
            None
        };
        assert_eq!(parsed.get("note").and_then(Value::as_str), expected_note);
        assert!(
            gw.calls()
                .iter()
                .all(|(jid, _)| jid != LOCKED_JID && jid != LOCKED_LID)
        );
    }
}

#[tokio::test]
async fn mcp_check_presence_enforces_allow_chats_and_rejects_invalid_inputs() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("allow.db")).unwrap();
    let gw = Arc::new(PresenceMockGateway::new(Some(false), None));
    let policy = SecurityPolicy::default()
        .with_allowed_chats(Some("56911112222@s.whatsapp.net"))
        .unwrap();
    let srv = build_mcp(&dir, store, gw.clone(), policy, "contacts");

    for (jid, wait) in [
        ("56911112222@s.whatsapp.net", Some(0)),
        ("56911112222@s.whatsapp.net", Some(6)),
        ("120363012345678901@g.us", Some(3)),
        ("120363099999999999@newsletter", Some(3)),
        ("56999990000@s.whatsapp.net", Some(3)),
    ] {
        assert!(
            srv.check_presence(Parameters(CheckPresenceArgs {
                jid: jid.to_string(),
                wait_seconds: wait,
            }))
            .await
            .is_err(),
            "expected error for jid={jid} wait={wait:?}"
        );
    }

    let ok = srv
        .check_presence(Parameters(CheckPresenceArgs {
            jid: "56911112222@s.whatsapp.net".to_string(),
            wait_seconds: Some(4),
        }))
        .await
        .unwrap();
    let val: Value = serde_json::from_str(&ok.content[0].as_text().unwrap().text).unwrap();
    assert_eq!(val["status"], "available");
    assert_eq!(
        gw.calls(),
        vec![("56911112222@s.whatsapp.net".to_string(), 4)]
    );
}

#[test]
fn cli_exposes_auto_qr_relink_conflict_and_presence_subcommand() {
    let daemon_help = Command::new(bin())
        .args(["daemon", "--help"])
        .output()
        .unwrap();
    assert!(daemon_help.status.success());
    let dh = String::from_utf8_lossy(&daemon_help.stdout);
    assert!(
        dh.contains("auto"),
        "daemon --help missing auto qr-mode: {dh}"
    );
    assert!(dh.contains("--auto-relink-on-logout"));
    assert!(dh.contains("--no-auto-relink"));

    let conflict = Command::new(bin())
        .args(["daemon", "--auto-relink-on-logout", "--no-auto-relink"])
        .output()
        .unwrap();
    assert!(!conflict.status.success());
    let cerr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        cerr.contains("cannot be used with"),
        "expected clap conflict error, got: {cerr}"
    );

    let presence_help = Command::new(bin())
        .args(["presence", "--help"])
        .output()
        .unwrap();
    assert!(
        presence_help.status.success(),
        "presence --help failed: {presence_help:?}"
    );
    assert!(String::from_utf8_lossy(&presence_help.stdout).contains("--wait-seconds"));

    let dir = TempDir::new().unwrap();
    let presence_run = Command::new(bin())
        .args([
            "presence",
            "56912345678",
            "--wait-seconds",
            "4",
            "--store-dir",
            dir.path().to_str().unwrap(),
            "--api-url",
            "http://127.0.0.1:9",
        ])
        .output()
        .unwrap();
    let perr = String::from_utf8_lossy(&presence_run.stderr);
    assert!(
        !perr.contains("unexpected argument") && !perr.contains("unrecognized subcommand"),
        "presence args failed clap parsing: {perr}"
    );
}

struct OfflineGateway;

fn offline<T>() -> AppResult<T> {
    Err(AppError::Gateway("daemon unreachable".to_string()))
}

#[async_trait]
impl WhatsAppGateway for OfflineGateway {
    async fn health(&self) -> AppResult<HealthResponse> {
        offline()
    }
    async fn check_presence(&self, _j: &str, _w: PresenceWaitSecs) -> AppResult<PresenceInfo> {
        offline()
    }
    async fn usage_stats(&self, _w: u64) -> AppResult<UsageSummary> {
        offline()
    }
    async fn send_text(
        &self,
        _r: &str,
        _m: &str,
        _rep: Option<&str>,
        _men: &[String],
        _t: u8,
    ) -> AppResult<SendResult> {
        offline()
    }
    async fn send_file(&self, _r: &str, _p: &str, _c: Option<&str>) -> AppResult<SendResult> {
        offline()
    }
    async fn send_audio(&self, _r: &str, _p: &str) -> AppResult<SendResult> {
        offline()
    }
    async fn send_poll(&self, _r: &str, _q: &str, _o: &[String], _s: u32) -> AppResult<SendResult> {
        offline()
    }
    async fn download_media(&self, _id: &str, _j: &str, _t: bool) -> AppResult<DownloadResult> {
        offline()
    }
    async fn react_message(
        &self,
        _j: &str,
        _id: &str,
        _e: &str,
        _s: Option<&str>,
        _me: bool,
    ) -> AppResult<ActionResult> {
        offline()
    }
    async fn edit_message(&self, _j: &str, _id: &str, _t: &str) -> AppResult<ActionResult> {
        offline()
    }
    async fn delete_message(
        &self,
        _j: &str,
        _id: &str,
        _s: Option<&str>,
    ) -> AppResult<ActionResult> {
        offline()
    }
    async fn forward_message(&self, _s: &str, _id: &str, _t: &str) -> AppResult<SendResult> {
        offline()
    }
    async fn mark_read(
        &self,
        _j: &str,
        _ids: &[String],
        _s: Option<&str>,
    ) -> AppResult<ActionResult> {
        offline()
    }
    async fn fetch_history(&self, _j: &str, _c: u32) -> AppResult<ActionResult> {
        offline()
    }
    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
        offline()
    }
}

#[tokio::test]
async fn http_and_mcp_presence_block_device_suffix_bypass_for_locked_and_allowlist() {
    let locked_dev = "56933334444:0@s.whatsapp.net";
    let locked_lid_dev = "333444555666:1@lid";
    let empty_user = ":0@s.whatsapp.net";

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    seed_locked_chat_with_lid(&store);
    let gw = Arc::new(PresenceMockGateway::new(Some(false), Some(MISSING_JID)));
    let app = build_http(&dir, store.clone(), gw.clone(), SecurityPolicy::default());
    let srv = build_mcp(
        &dir,
        store.clone(),
        gw.clone(),
        SecurityPolicy::default(),
        "contacts",
    );

    let (bad_http, _) = post_presence(&app, "admin-tok", json!({ "jid": empty_user })).await;
    assert_eq!(bad_http, StatusCode::BAD_REQUEST);
    assert!(
        srv.check_presence(Parameters(CheckPresenceArgs {
            jid: empty_user.to_string(),
            wait_seconds: None
        }))
        .await
        .is_err()
    );

    let (ms, mb) = post_presence(&app, "admin-tok", json!({ "jid": MISSING_JID })).await;
    assert_eq!(ms, StatusCode::OK);
    let missing_norm = normalize_oracle(&mb, MISSING_JID);
    for target in [locked_dev, locked_lid_dev] {
        let (st, bd) = post_presence(&app, "admin-tok", json!({ "jid": target })).await;
        assert_eq!(st, StatusCode::OK);
        let stripped = target
            .split_once('@')
            .map(|(u, s)| format!("{}@{s}", u.split(':').next().unwrap()))
            .unwrap();
        assert_eq!(normalize_oracle(&bd, &stripped), missing_norm);
        let mcp_res = srv
            .check_presence(Parameters(CheckPresenceArgs {
                jid: target.to_string(),
                wait_seconds: None,
            }))
            .await
            .unwrap();
        assert_eq!(
            normalize_oracle(&mcp_res.content[0].as_text().unwrap().text, &stripped),
            missing_norm
        );
    }
    assert!(gw.calls().iter().all(|(jid, _)| jid == MISSING_JID));

    let allow_policy = SecurityPolicy::default()
        .with_allowed_chats(Some(LOCKED_JID))
        .unwrap();
    let allow_app = build_http(&dir, store.clone(), gw.clone(), allow_policy.clone());
    let allow_srv = build_mcp(&dir, store, gw, allow_policy, "contacts");
    let (allow_st, allow_bd) =
        post_presence(&allow_app, "admin-tok", json!({ "jid": locked_dev })).await;
    assert_eq!(allow_st, StatusCode::OK);
    assert_eq!(normalize_oracle(&allow_bd, LOCKED_JID), missing_norm);
    assert!(
        allow_srv
            .check_presence(Parameters(CheckPresenceArgs {
                jid: locked_dev.to_string(),
                wait_seconds: None
            }))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn mcp_and_http_presence_offline_daemon_preserves_zero_oracle() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("offline.db")).unwrap();
    seed_locked_chat_with_lid(&store);
    let gw: Arc<dyn WhatsAppGateway> = Arc::new(OfflineGateway);
    let app = build_router_full(
        gw.clone(),
        Arc::new(PairingHub::new()),
        Some("admin-tok".to_string()),
        SecurityPolicy::default(),
        Some(store.clone()),
        None,
        ToolsetsFilter::all(),
        dir.path().to_path_buf(),
        false,
    );
    let srv = WhatsAppMcpServer::new_with_options(
        store,
        gw,
        SecurityPolicy::default(),
        ToolsetsFilter::parse("contacts").unwrap(),
        None,
        "mcp-stdio".to_string(),
        dir.path().to_path_buf(),
    );

    for target in [LOCKED_JID, MISSING_JID] {
        let (st, bd) = post_presence(&app, "admin-tok", json!({ "jid": target })).await;
        assert!(
            !st.is_success(),
            "offline daemon must not return Ok for {target}: {bd}"
        );
        assert!(
            srv.check_presence(Parameters(CheckPresenceArgs {
                jid: target.to_string(),
                wait_seconds: None
            }))
            .await
            .is_err(),
            "offline MCP must return Err for {target}"
        );
    }
}

#[tokio::test]
async fn locked_chat_presence_matches_probe_timing_and_cooldown() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("timing.db")).unwrap();
    seed_locked_chat_with_lid(&store);
    let gw = Arc::new(PresenceMockGateway::new(Some(false), None));
    let app = build_router_full(
        gw.clone(),
        Arc::new(PairingHub::new()),
        Some("admin-tok".to_string()),
        SecurityPolicy::default(),
        Some(store.clone()),
        None,
        ToolsetsFilter::all(),
        dir.path().to_path_buf(),
        false,
    );
    let srv = build_mcp(
        &dir,
        store,
        gw.clone(),
        SecurityPolicy::default(),
        "contacts",
    );

    let t0 = std::time::Instant::now();
    let (st1, _) = post_presence(
        &app,
        "admin-tok",
        json!({ "jid": LOCKED_JID, "wait_seconds": 1 }),
    )
    .await;
    let first_http = t0.elapsed();
    assert_eq!(st1, StatusCode::OK);
    assert!(
        first_http >= std::time::Duration::from_millis(900),
        "first locked HTTP probe must spend wait_seconds to avoid timing oracle, got {first_http:?}"
    );

    let t1 = std::time::Instant::now();
    let (st2, _) = post_presence(
        &app,
        "admin-tok",
        json!({ "jid": LOCKED_LID, "wait_seconds": 1 }),
    )
    .await;
    let second_http = t1.elapsed();
    assert_eq!(st2, StatusCode::OK);
    assert!(
        second_http < std::time::Duration::from_millis(500),
        "second locked HTTP probe inside cooldown must return promptly, got {second_http:?}"
    );

    let t2 = std::time::Instant::now();
    let mcp_first = srv
        .check_presence(Parameters(CheckPresenceArgs {
            jid: LOCKED_JID.to_string(),
            wait_seconds: Some(1),
        }))
        .await;
    let first_mcp = t2.elapsed();
    assert!(mcp_first.is_ok());
    assert!(
        first_mcp >= std::time::Duration::from_millis(900),
        "first locked MCP probe must spend wait_seconds to avoid timing oracle, got {first_mcp:?}"
    );

    let t3 = std::time::Instant::now();
    let mcp_second = srv
        .check_presence(Parameters(CheckPresenceArgs {
            jid: LOCKED_LID.to_string(),
            wait_seconds: Some(1),
        }))
        .await;
    let second_mcp = t3.elapsed();
    assert!(mcp_second.is_ok());
    assert!(
        second_mcp < std::time::Duration::from_millis(500),
        "second locked MCP probe inside cooldown must return promptly, got {second_mcp:?}"
    );
    assert!(
        gw.calls().is_empty(),
        "locked timing parity must never invoke gateway"
    );
}
