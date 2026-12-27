#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use chrono::Utc;
use serde_json::json;
use tempfile::TempDir;
use tower::ServiceExt;

use whatsapp_mcp_rs::config::ToolsetsFilter;
use whatsapp_mcp_rs::daemon::http_api::{
    build_router, build_router_full, build_router_with_options, build_router_with_pairing,
};
use whatsapp_mcp_rs::domain::models::{
    ActionResult, DownloadResult, GroupInfo, HealthResponse, SendResult, StoreStats,
};
use whatsapp_mcp_rs::domain::pairing::PairingHub;
use whatsapp_mcp_rs::domain::protocol::{ConnectionStatus, HealthSnapshot, VersionSource};
use whatsapp_mcp_rs::domain::security::SecurityPolicy;
use whatsapp_mcp_rs::domain::telemetry::{SystemResourceSnapshot, UsageSummary};
use whatsapp_mcp_rs::error::{AppError, AppResult};
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;
use whatsapp_mcp_rs::storage::sqlite::SqliteMessageStore;

#[derive(Default)]
struct MockGateway {
    calls: Mutex<Vec<String>>,
    fail_send: bool,
}

#[async_trait]
impl WhatsAppGateway for MockGateway {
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
                started_at: Utc::now(),
                last_connected_at: Some(Utc::now()),
                last_event: Some("connected".to_string()),
                last_error: None,
                remediation_hint: None,
                uptime_seconds: 12,
                stealth_presence: None,
            },
            store: StoreStats {
                chats: 3,
                messages: 42,
                contacts: 5,
                lid_mappings: 2,
                reactions: 1,
            },
            update_status: None,
            outbound_safety: None,
        })
    }

    async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
        Ok(UsageSummary {
            window_hours,
            total_calls: 5,
            total_errors: 0,
            total_response_bytes: 512,
            total_est_tokens: 128,
            by_tool: vec![],
            resources: SystemResourceSnapshot::default(),
            store: StoreStats::default(),
        })
    }

    async fn trigger_relink(
        &self,
        _wait_seconds: u64,
        _open_browser: bool,
    ) -> AppResult<whatsapp_mcp_rs::domain::models::RelinkStatus> {
        Ok(whatsapp_mcp_rs::domain::models::RelinkStatus {
            status: "relinking".to_string(),
            qr_url: Some("http://127.0.0.1:18785/qr?token=fresh".to_string()),
            connected_jid: None,
            message: "relink started".to_string(),
        })
    }

    async fn send_text(
        &self,
        recipient: &str,
        message: &str,
        reply_to_message_id: Option<&str>,
        mentions: &[String],
        typing_seconds: u8,
    ) -> AppResult<SendResult> {
        if self.fail_send {
            return Err(AppError::Gateway("upstream disconnected".to_string()));
        }
        self.calls.lock().unwrap().push(format!(
            "text:{recipient}:{message}:reply={}:mentions={}:typing={typing_seconds}",
            reply_to_message_id.unwrap_or(""),
            mentions.join(",")
        ));
        Ok(SendResult {
            success: true,
            message_id: Some("id-text-1".to_string()),
            recipient: recipient.to_string(),
            message: "ok".to_string(),
        })
    }

    async fn send_file(
        &self,
        recipient: &str,
        media_path: &str,
        caption: Option<&str>,
    ) -> AppResult<SendResult> {
        self.calls.lock().unwrap().push(format!(
            "file:{recipient}:{media_path}:{}",
            caption.unwrap_or("")
        ));
        Ok(SendResult {
            success: true,
            message_id: Some("id-file-1".to_string()),
            recipient: recipient.to_string(),
            message: "file ok".to_string(),
        })
    }

    async fn send_audio(&self, recipient: &str, media_path: &str) -> AppResult<SendResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("audio:{recipient}:{media_path}"));
        Ok(SendResult {
            success: true,
            message_id: Some("id-audio-1".to_string()),
            recipient: recipient.to_string(),
            message: "audio ok".to_string(),
        })
    }

    async fn send_sticker(
        &self,
        recipient: &str,
        media_path: &str,
        audio_path: Option<&str>,
        reply_to_message_id: Option<&str>,
    ) -> AppResult<SendResult> {
        self.calls.lock().unwrap().push(format!(
            "sticker:{recipient}:{media_path}:aud={}:reply={}",
            audio_path.unwrap_or(""),
            reply_to_message_id.unwrap_or("")
        ));
        Ok(SendResult {
            success: true,
            message_id: Some("id-sticker-1".to_string()),
            recipient: recipient.to_string(),
            message: "sticker ok".to_string(),
        })
    }

    async fn send_poll(
        &self,
        recipient: &str,
        question: &str,
        options: &[String],
        selectable_count: u32,
    ) -> AppResult<SendResult> {
        self.calls.lock().unwrap().push(format!(
            "poll:{recipient}:{question}:{}:{selectable_count}",
            options.join("|")
        ));
        Ok(SendResult {
            success: true,
            message_id: Some("id-poll-1".to_string()),
            recipient: recipient.to_string(),
            message: "poll ok".to_string(),
        })
    }

    async fn download_media(
        &self,
        message_id: &str,
        chat_jid: &str,
        transcribe: bool,
    ) -> AppResult<DownloadResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("download:{message_id}:{chat_jid}:{transcribe}"));
        Ok(DownloadResult {
            success: true,
            message: "downloaded".to_string(),
            file_path: Some("/tmp/doc.pdf".to_string()),
            mime_type: Some("application/pdf".to_string()),
            audio_file_path: None,
            audio_mime_type: None,
            transcript: transcribe.then(|| "hola mundo".to_string()),
        })
    }

    async fn react_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        emoji: &str,
        _sender_jid: Option<&str>,
        _from_me: bool,
    ) -> AppResult<ActionResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("react:{chat_jid}:{message_id}:{emoji}"));
        Ok(ActionResult {
            success: true,
            message: "reacted".to_string(),
            id: Some("r1".to_string()),
        })
    }

    async fn edit_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_text: &str,
    ) -> AppResult<ActionResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("edit:{chat_jid}:{message_id}:{new_text}"));
        Ok(ActionResult {
            success: true,
            message: "edited".to_string(),
            id: Some("e1".to_string()),
        })
    }

    async fn delete_message(
        &self,
        chat_jid: &str,
        message_id: &str,
        _admin_sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("delete:{chat_jid}:{message_id}"));
        Ok(ActionResult {
            success: true,
            message: "deleted".to_string(),
            id: Some("d1".to_string()),
        })
    }

    async fn forward_message(
        &self,
        source_chat_jid: &str,
        message_id: &str,
        target_recipient: &str,
    ) -> AppResult<SendResult> {
        self.calls.lock().unwrap().push(format!(
            "forward:{source_chat_jid}:{message_id}:{target_recipient}"
        ));
        Ok(SendResult {
            success: true,
            message_id: Some("f1".to_string()),
            recipient: target_recipient.to_string(),
            message: "forwarded".to_string(),
        })
    }

    async fn mark_read(
        &self,
        chat_jid: &str,
        message_ids: &[String],
        _sender_jid: Option<&str>,
    ) -> AppResult<ActionResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("mark_read:{chat_jid}:{}", message_ids.len()));
        Ok(ActionResult {
            success: true,
            message: "read".to_string(),
            id: None,
        })
    }

    async fn list_newsletters(
        &self,
    ) -> AppResult<Vec<whatsapp_mcp_rs::domain::models::NewsletterSummary>> {
        Ok(vec![
            whatsapp_mcp_rs::domain::models::NewsletterSummary {
                jid: "120363111111@newsletter".to_string(),
                name: "Permitido".to_string(),
                description: None,
                subscriber_count: Some(50),
                invite_code: None,
                muted: false,
            },
            whatsapp_mcp_rs::domain::models::NewsletterSummary {
                jid: "120363222222@newsletter".to_string(),
                name: "Externo".to_string(),
                description: None,
                subscriber_count: Some(10),
                invite_code: None,
                muted: false,
            },
            whatsapp_mcp_rs::domain::models::NewsletterSummary {
                jid: "120363333333@newsletter".to_string(),
                name: "Bloqueado".to_string(),
                description: None,
                subscriber_count: Some(2),
                invite_code: None,
                muted: true,
            },
        ])
    }

    async fn get_newsletter_messages(
        &self,
        newsletter_jid: &str,
        _count: u32,
        _before_server_id: Option<u64>,
    ) -> AppResult<Vec<whatsapp_mcp_rs::domain::models::NewsletterMessageSummary>> {
        Ok(vec![
            whatsapp_mcp_rs::domain::models::NewsletterMessageSummary {
                server_id: 7,
                message_id: Some(format!("nl-{newsletter_jid}")),
                timestamp: chrono::Utc::now(),
                message_type: "text".to_string(),
                content: "Post permitido".to_string(),
                reaction_counts: Vec::new(),
            },
        ])
    }

    async fn archive_chat(&self, chat_jid: &str, archived: bool) -> AppResult<ActionResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("archive:{chat_jid}:{archived}"));
        Ok(ActionResult {
            success: true,
            message: "archived".to_string(),
            id: None,
        })
    }

    async fn lock_chat(&self, chat_jid: &str, locked: bool) -> AppResult<ActionResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("lock:{chat_jid}:{locked}"));
        Ok(ActionResult {
            success: true,
            message: "locked".to_string(),
            id: None,
        })
    }

    async fn post_status_text(
        &self,
        _text: &str,
        _background_argb: Option<u32>,
        _recipients: &[String],
    ) -> AppResult<SendResult> {
        Ok(SendResult {
            success: true,
            message_id: Some("st1".to_string()),
            recipient: "status@broadcast".to_string(),
            message: "status posted".to_string(),
        })
    }

    async fn fetch_history(&self, chat_jid: &str, count: u32) -> AppResult<ActionResult> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("history:{chat_jid}:{count}"));
        Ok(ActionResult {
            success: true,
            message: "requested".to_string(),
            id: Some("h1".to_string()),
        })
    }

    async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
        Ok(vec![GroupInfo {
            jid: "12036301@g.us".to_string(),
            subject: Some("Familia".to_string()),
            participant_count: Some(5),
        }])
    }
}

#[tokio::test]
async fn health_stats_send_and_action_routes_work_end_to_end() {
    let dir = TempDir::new().unwrap();
    let pdf_path = dir.path().join("guia.pdf");
    std::fs::write(&pdf_path, b"%PDF-1.4\n").unwrap();

    let mock = Arc::new(MockGateway::default());
    let app = build_router(mock.clone());

    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri("/api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    let body = to_bytes(health_resp.into_body(), 16 * 1024).await.unwrap();
    let parsed: HealthResponse = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed.protocol.status, ConnectionStatus::Connected);
    assert_eq!(parsed.store.messages, 42);

    let stats_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri("/api/stats?window_hours=12")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stats_resp.status(), StatusCode::OK);
    let stats_body = to_bytes(stats_resp.into_body(), 16 * 1024).await.unwrap();
    let stats_parsed: UsageSummary = serde_json::from_slice(&stats_body).unwrap();
    assert_eq!(stats_parsed.window_hours, 12);
    assert_eq!(stats_parsed.total_calls, 5);

    // Send text with reply + mention + typing
    let reply_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/send")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": "12036301@g.us",
                        "message": "Hola @Alice",
                        "reply_to_message_id": "m0",
                        "mentions": ["15550002222"],
                        "typing_seconds": 2
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reply_resp.status(), StatusCode::OK);

    // File send with caption
    let send_file_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/send")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": "15550002222@s.whatsapp.net",
                        "media_path": pdf_path.to_string_lossy().to_string(),
                        "message": "Aquí tienes"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(send_file_resp.status(), StatusCode::OK);

    // Missing both message & media_path -> 400
    let bad_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/send")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "recipient": "15550002222" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    for (uri, payload) in [
        (
            "/api/send-poll",
            json!({"recipient": "15550002222@s.whatsapp.net", "question": "Día?", "options": ["Lunes", "Martes"], "selectable_count": 1}),
        ),
        (
            "/api/react",
            json!({"chat_jid": "15550002222@s.whatsapp.net", "message_id": "m1", "emoji": "🔥"}),
        ),
        (
            "/api/edit",
            json!({"chat_jid": "15550002222@s.whatsapp.net", "message_id": "m1", "new_text": "Editado"}),
        ),
        (
            "/api/delete",
            json!({"chat_jid": "15550002222@s.whatsapp.net", "message_id": "m1"}),
        ),
        (
            "/api/forward",
            json!({"source_chat_jid": "15550002222@s.whatsapp.net", "message_id": "m1", "target_recipient": "15550001111"}),
        ),
        (
            "/api/mark-read",
            json!({"chat_jid": "15550002222@s.whatsapp.net", "message_ids": ["m1", "m2"]}),
        ),
        (
            "/api/fetch-history",
            json!({"chat_jid": "15550002222@s.whatsapp.net", "count": 20}),
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("host", "127.0.0.1:18785")
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "failed route {uri}");
    }

    let groups_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri("/api/groups")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(groups_resp.status(), StatusCode::OK);

    let recorded = mock.calls.lock().unwrap().clone();
    assert_eq!(recorded.len(), 9);
    assert!(recorded[0].contains("reply=m0:mentions=15550002222:typing=2"));
    assert!(recorded[1].contains("guia.pdf:Aquí tienes"));
}

#[tokio::test]
async fn bearer_auth_and_streamable_http_mcp_endpoint_work() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    let pairing = Arc::new(PairingHub::new());
    let policy = SecurityPolicy::new(false, Some("15550002222"))
        .unwrap()
        .with_store_dir(Some(dir.path()));

    let app = build_router_full(
        Arc::new(MockGateway::default()),
        pairing,
        Some("secret-tok".to_string()),
        policy,
        Some(store),
        None,
        ToolsetsFilter::all(),
        dir.path().to_path_buf(),
        true,
    );

    // Unauthenticated REST & MCP calls fail 401
    let unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri("/api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let unauth_mcp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:8085")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_mcp.status(), StatusCode::UNAUTHORIZED);

    // Valid Streamable HTTP MCP initialize request returns 200
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1.0"}
        }
    });
    let ok_mcp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:8085")
                .header("authorization", "Bearer secret-tok")
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(init_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_mcp.status(), StatusCode::OK);
    let init_bytes = to_bytes(ok_mcp.into_body(), 32 * 1024).await.unwrap();
    let init_text = String::from_utf8_lossy(&init_bytes);
    assert!(
        init_text.contains("whatsapp-mcp-rs"),
        "unexpected mcp body: {init_text}"
    );

    // Disallowed recipient rejected 400
    let blocked = app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/send")
                .header("authorization", "Bearer secret-tok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": "15550003333",
                        "message": "No permitido"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn bearer_auth_and_security_policy_enforced_on_api() {
    let pairing = Arc::new(PairingHub::new());
    let policy = SecurityPolicy::new(false, Some("15550002222")).unwrap();
    let app = build_router_with_options(
        Arc::new(MockGateway::default()),
        pairing,
        Some("secret-tok".to_string()),
        policy,
    );

    let auth_ok = app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri("/api/health")
                .header("authorization", "Bearer secret-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(auth_ok.status(), StatusCode::OK);
}

#[tokio::test]
async fn maps_gateway_failures_to_502() {
    let mock = Arc::new(MockGateway {
        fail_send: true,
        ..Default::default()
    });
    let app = build_router(mock);

    let resp = app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/send")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": "15550002222@s.whatsapp.net",
                        "message": "Hola"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
}

fn ws_upgrade_request(uri: String) -> Request<Body> {
    Request::builder()
        .header("host", "127.0.0.1:18785")
        .uri(uri)
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn qr_page_and_ws_enforce_single_token_and_single_socket() {
    let pairing = Arc::new(PairingHub::new());
    let (token, first) = pairing.publish_qr("2@payload-demo", 60).unwrap();
    assert!(first);

    let app = build_router_with_pairing(Arc::new(MockGateway::default()), pairing.clone());

    let bad_qr = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri("/qr?token=wrong")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_qr.status(), StatusCode::FORBIDDEN);

    let bad_ws = app
        .clone()
        .oneshot(ws_upgrade_request("/qr/ws?token=wrong".to_string()))
        .await
        .unwrap();
    assert_eq!(bad_ws.status(), StatusCode::FORBIDDEN);

    let ok_qr = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri(format!("/qr?token={token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_qr.status(), StatusCode::OK);
    assert_eq!(
        ok_qr
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    let lease = pairing.try_acquire_socket(&token).unwrap();
    let conflict_ws = app
        .clone()
        .oneshot(ws_upgrade_request(format!("/qr/ws?token={token}")))
        .await
        .unwrap();
    assert_eq!(conflict_ws.status(), StatusCode::CONFLICT);
    drop(lease);

    pairing.mark_connected(Some("15550001111@s.whatsapp.net".to_string()));
    let retired_qr = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri(format!("/qr?token={token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(retired_qr.status(), StatusCode::GONE);

    let retired_ws = app
        .oneshot(ws_upgrade_request(format!("/qr/ws?token={token}")))
        .await
        .unwrap();
    assert_eq!(retired_ws.status(), StatusCode::GONE);
}

#[tokio::test]
async fn occupied_port_falls_back_to_ephemeral_and_updates_api_url_discovery() {
    use tokio::net::TcpListener;
    use whatsapp_mcp_rs::config::DEFAULT_API_URL;
    use whatsapp_mcp_rs::domain::security::{
        remove_active_api_url, resolve_api_url, write_active_api_url,
    };

    // Occupy a local port
    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let occupied_addr = occupied.local_addr().unwrap();
    assert!(TcpListener::bind(occupied_addr).await.is_err());

    // Ephemeral fallback succeeds on another free port while occupied remains held
    let fallback = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fallback_addr = fallback.local_addr().unwrap();
    assert_ne!(fallback_addr.port(), occupied_addr.port());

    let dir = TempDir::new().unwrap();
    let discovered_url = format!("http://{fallback_addr}");
    write_active_api_url(dir.path(), &discovered_url).unwrap();
    assert_eq!(
        resolve_api_url(dir.path(), None, DEFAULT_API_URL),
        discovered_url
    );
    remove_active_api_url(dir.path());
    assert_eq!(
        resolve_api_url(dir.path(), None, DEFAULT_API_URL),
        DEFAULT_API_URL
    );
}

fn parse_mcp_http_json(bytes: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return val;
    }
    for line in trimmed.lines() {
        if let Some(rest) = line.strip_prefix("data:")
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(rest.trim())
        {
            return val;
        }
    }
    panic!("unexpected MCP HTTP payload: {text}");
}

async fn mcp_http_open_session(app: &axum::Router, token: &str) -> String {
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "test-http", "version": "1.0"}
        }
    });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(init_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let session_id = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .expect("missing mcp-session-id header")
        .to_string();

    let initialized_notif = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let notif_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .header("mcp-session-id", &session_id)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(initialized_notif.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(notif_resp.status().is_success());
    session_id
}

#[tokio::test]
async fn streamable_http_mcp_shares_pending_confirm_store_across_sessions() {
    use whatsapp_mcp_rs::domain::models::DraftConfirmation;

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    let mock = Arc::new(MockGateway::default());
    let policy = SecurityPolicy::new(false, Some("15550002222"))
        .unwrap()
        .with_confirm_send(true)
        .with_store_dir(Some(dir.path()));

    let app = build_router_full(
        mock.clone(),
        Arc::new(PairingHub::new()),
        Some("secret-tok".to_string()),
        policy,
        Some(store),
        None,
        ToolsetsFilter::all(),
        dir.path().to_path_buf(),
        true,
    );

    // Session 1 stages send_message -> returns confirm_token without sending yet
    let s1 = mcp_http_open_session(&app, "secret-tok").await;
    let stage_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "send_message",
            "arguments": {
                "recipient": "15550002222",
                "message": "Hola via HTTP MCP"
            }
        }
    });
    let stage_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer secret-tok")
                .header("mcp-session-id", &s1)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(stage_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stage_resp.status(), StatusCode::OK);
    let stage_body = to_bytes(stage_resp.into_body(), 32 * 1024).await.unwrap();
    let stage_json = parse_mcp_http_json(&stage_body);
    let draft_text = stage_json["result"]["content"][0]["text"]
        .as_str()
        .expect("missing staged draft text");
    let draft: DraftConfirmation = serde_json::from_str(draft_text).unwrap();
    assert_eq!(draft.status, "confirmation_required");
    assert!(mock.calls.lock().unwrap().is_empty());

    // Session 2 confirms the token created in Session 1 -> succeeds and dispatches once
    let s2 = mcp_http_open_session(&app, "secret-tok").await;
    assert_ne!(s1, s2);
    let confirm_req = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "confirm_send",
            "arguments": {
                "confirm_token": draft.confirm_token
            }
        }
    });
    let confirm_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer secret-tok")
                .header("mcp-session-id", &s2)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(confirm_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(confirm_resp.status(), StatusCode::OK);
    let confirm_body = to_bytes(confirm_resp.into_body(), 32 * 1024).await.unwrap();
    let confirm_text = String::from_utf8_lossy(&confirm_body);
    assert!(
        confirm_text.contains("id-text-1"),
        "expected confirmed send result, got: {confirm_text}"
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn http_routes_audit_mutations_dedup_internal_header_and_enforce_lid_allowlist() {
    use whatsapp_mcp_rs::domain::security::INTERNAL_AUDITED_HEADER;
    use whatsapp_mcp_rs::domain::telemetry::{AuditEntry, AuditLogger};

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();
    store
        .upsert_lid_mapping("100000000000001@lid", "15550002222@s.whatsapp.net")
        .unwrap();

    let audit = Arc::new(AuditLogger::new(&store_dir).unwrap());
    let policy = SecurityPolicy::new(false, Some("15550002222"))
        .unwrap()
        .with_allowed_chats(Some("15550002222"))
        .unwrap()
        .with_store_dir(Some(&store_dir));

    let app = build_router_full(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        Some("secret-tok".to_string()),
        policy,
        Some(store),
        Some(audit.clone()),
        ToolsetsFilter::all(),
        store_dir.clone(),
        false,
    );

    // Direct /api/react and /api/delete on mapped @lid succeed and log to audit.jsonl
    for (uri, body) in [
        (
            "/api/react",
            json!({"chat_jid": "100000000000001@lid", "message_id": "m1", "emoji": "👍"}),
        ),
        (
            "/api/delete",
            json!({"chat_jid": "100000000000001@lid", "message_id": "m1"}),
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("host", "127.0.0.1:18785")
                    .method("POST")
                    .uri(uri)
                    .header("authorization", "Bearer secret-tok")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "expected OK on {uri}");
    }

    // Internal x-wa-mcp-audited header suppresses duplicate http-api audit entry
    let dedup_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/send")
                .header("authorization", "Bearer secret-tok")
                .header(INTERNAL_AUDITED_HEADER, "1")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"recipient": "15550002222", "message": "Auditado por MCP"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dedup_resp.status(), StatusCode::OK);

    // Disallowed chats are rejected on /api/download, /api/fetch-history, and /api/forward
    for (uri, body) in [
        (
            "/api/download",
            json!({"message_id": "m9", "chat_jid": "15550009999@s.whatsapp.net", "transcribe": false}),
        ),
        (
            "/api/fetch-history",
            json!({"chat_jid": "15550009999@s.whatsapp.net", "count": 10}),
        ),
        (
            "/api/forward",
            json!({
                "source_chat_jid": "15550009999@s.whatsapp.net",
                "message_id": "m9",
                "target_recipient": "15550002222"
            }),
        ),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("host", "127.0.0.1:18785")
                    .method("POST")
                    .uri(uri)
                    .header("authorization", "Bearer secret-tok")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 on disallowed chat for {uri}"
        );
    }

    // Allowed @lid on /api/download succeeds
    let ok_dl = app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/download")
                .header("authorization", "Bearer secret-tok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"message_id": "m1", "chat_jid": "100000000000001@lid", "transcribe": false})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_dl.status(), StatusCode::OK);

    // Verify audit.jsonl contains react_message, delete_message, and the 2 failed mutations (fetch_history, forward_message),
    // and ZERO entries for the x-wa-mcp-audited /api/send call!
    let raw_audit = std::fs::read_to_string(audit.path()).unwrap();
    let entries: Vec<AuditEntry> = raw_audit
        .lines()
        .map(|l| serde_json::from_str::<AuditEntry>(l).unwrap())
        .collect();
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].tool, "react_message");
    assert_eq!(entries[0].outcome, "ok");
    assert_eq!(entries[1].tool, "delete_message");
    assert_eq!(entries[1].outcome, "ok");
    assert_eq!(entries[2].tool, "fetch_history");
    assert_eq!(entries[2].outcome, "error");
    assert_eq!(entries[3].tool, "forward_message");
    assert_eq!(entries[3].outcome, "error");
    assert!(!entries.iter().any(|e| e.tool == "send_message"));
}

#[tokio::test]
async fn browser_and_cli_locked_chat_unlock_enforces_token_and_pbkdf2_secret() {
    use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
    use whatsapp_mcp_rs::domain::chat_lock::{CHAT_LOCK_META_KEY, ChatLockHub, StoredSecretCode};

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();
    let stored = StoredSecretCode::create_local("mi-pin-seguro").unwrap();
    store
        .set_metadata(CHAT_LOCK_META_KEY, &serde_json::to_string(&stored).unwrap())
        .unwrap();

    let mock = Arc::new(MockGateway::default());
    let pairing = Arc::new(PairingHub::new());
    let chat_lock = Arc::new(ChatLockHub::new());
    let app = build_router_full_with_chat_lock(
        mock,
        pairing,
        chat_lock.clone(),
        Some("secret-tok".to_string()),
        SecurityPolicy::default(),
        Some(store),
        None,
        ToolsetsFilter::default_enabled(),
        store_dir,
        false,
    );

    // Invalid token on /unlock returns 403
    let bad_page = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri("/unlock?token=bogus")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_page.status(), StatusCode::FORBIDDEN);

    // Valid one-time token renders password form with no-store & DENY headers
    let tok = chat_lock.begin_browser_unlock(360);
    let default_page = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri(format!("/unlock?token={tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(default_page.status(), StatusCode::OK);
    let default_bytes = to_bytes(default_page.into_body(), 64 * 1024).await.unwrap();
    let default_html = String::from_utf8_lossy(&default_bytes);
    assert!(default_html.contains("Number(6)"));

    let tok = chat_lock.begin_browser_unlock(86_400);
    let ok_page = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .uri(format!("/unlock?token={tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_page.status(), StatusCode::OK);
    assert_eq!(ok_page.headers().get("cache-control").unwrap(), "no-store");
    assert_eq!(ok_page.headers().get("x-frame-options").unwrap(), "DENY");
    let page_bytes = to_bytes(ok_page.into_body(), 64 * 1024).await.unwrap();
    let page_html = String::from_utf8_lossy(&page_bytes);
    assert!(page_html.contains("data-minutes=\"6\""));
    assert!(page_html.contains("data-minutes=\"9\""));
    assert!(page_html.contains("data-custom=\"true\""));
    assert!(page_html.contains("<span>3 min</span>"));
    assert!(page_html.contains("<span>24 h</span>"));
    assert!(page_html.contains("Number(1440)"));
    assert!(!page_html.contains("expiredBanner"));

    for invalid_ttl in [120, 86_460] {
        let out_of_range = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("host", "127.0.0.1:18785")
                    .method("POST")
                    .uri(format!("/unlock?token={tok}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"code": "mi-pin-seguro", "ttl_seconds": invalid_ttl}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(out_of_range.status(), StatusCode::BAD_REQUEST);
        assert!(!chat_lock.is_unlocked());
    }

    // Wrong code returns 403 and keeps hub locked
    let wrong = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri(format!("/unlock?token={tok}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"code": "incorrecto"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::FORBIDDEN);
    assert!(!chat_lock.is_unlocked());

    let ok_submit = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri(format!("/unlock?token={tok}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"code": "mi-pin-seguro", "ttl_seconds": 86_400}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_submit.status(), StatusCode::OK);
    let ok_bytes = to_bytes(ok_submit.into_body(), 16 * 1024).await.unwrap();
    let ok_json: serde_json::Value = serde_json::from_slice(&ok_bytes).unwrap();
    assert_eq!(ok_json["expires_in_seconds"], 86_400);
    assert!(chat_lock.is_unlocked());

    let reuse = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri(format!("/unlock?token={tok}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"code": "mi-pin-seguro"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reuse.status(), StatusCode::FORBIDDEN);
    let reuse_bytes = to_bytes(reuse.into_body(), 16 * 1024).await.unwrap();
    let reuse_json: serde_json::Value = serde_json::from_slice(&reuse_bytes).unwrap();
    assert_eq!(reuse_json["ok"], false);
    assert!(reuse_json.get("expires_in_seconds").is_none());

    let bogus_while_unlocked = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/unlock?token=bogus")
                .header("content-type", "application/json")
                .body(Body::from(json!({"code": "cualquiera"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bogus_while_unlocked.status(), StatusCode::FORBIDDEN);
    let bogus_bytes = to_bytes(bogus_while_unlocked.into_body(), 16 * 1024)
        .await
        .unwrap();
    let bogus_json: serde_json::Value = serde_json::from_slice(&bogus_bytes).unwrap();
    assert_eq!(bogus_json["ok"], false);
    assert!(bogus_json.get("expires_in_seconds").is_none());

    // CLI bearer endpoint /api/locked/verify also works cleanly after re-lock
    chat_lock.lock();
    assert!(!chat_lock.is_unlocked());
    let cli_ok = app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/locked/verify")
                .header("authorization", "Bearer secret-tok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"code": "mi-pin-seguro", "ttl_seconds": 300}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cli_ok.status(), StatusCode::OK);
    assert!(chat_lock.is_unlocked());
}

#[tokio::test]
async fn extended_api_enforces_auth_read_only_locked_chat_and_clean_unlock_error() {
    use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
    use whatsapp_mcp_rs::domain::chat_lock::ChatLockHub;

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();

    let allowed_jid = "15556660001@s.whatsapp.net";
    let locked_jid = "15556660002@s.whatsapp.net";
    store.set_chat_locked(locked_jid, true).unwrap();

    // 1) Router with no secret code configured -> /unlock POST behaves identically (zero-oracle 403 + remaining_attempts)
    let chat_lock_empty = Arc::new(ChatLockHub::new());
    let app_empty = build_router_full_with_chat_lock(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        chat_lock_empty.clone(),
        Some("tok".to_string()),
        SecurityPolicy::new(false, Some(&format!("{allowed_jid},{locked_jid}"))).unwrap(),
        Some(store.clone()),
        None,
        ToolsetsFilter::all(),
        store_dir.clone(),
        false,
    );

    let tok_no_secret = chat_lock_empty.begin_browser_unlock(360);
    let no_secret_resp = app_empty
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri(format!("/unlock?token={tok_no_secret}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"code": "1234", "ttl_seconds": 360}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_secret_resp.status(), StatusCode::FORBIDDEN);
    let err_bytes = to_bytes(no_secret_resp.into_body(), 16 * 1024)
        .await
        .unwrap();
    let err_json: serde_json::Value = serde_json::from_slice(&err_bytes).unwrap();
    let err_msg = err_json["error"].as_str().unwrap();
    assert!(err_msg.contains("invalid secret code"));
    assert!(!err_msg.contains("no secret code"));
    assert_eq!(err_json["remaining_attempts"], 4);
    assert!(!err_msg.contains("App("));
    assert!(!err_msg.contains("Validation("));

    // 2) Bearer auth required on extended_api routes
    let unauth_archive = app_empty
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/chat/archive")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"chat_jid": allowed_jid, "archived": true}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_archive.status(), StatusCode::UNAUTHORIZED);

    // 3) Locked chat cannot be unlocked via /api/chat/lock or mutated via /api/chat/archive while locked
    let bypass_lock = app_empty
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/chat/lock")
                .header("authorization", "Bearer tok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"chat_jid": locked_jid, "locked": false}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bypass_lock.status(), StatusCode::NOT_FOUND);

    let hidden_archive = app_empty
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/chat/archive")
                .header("authorization", "Bearer tok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"chat_jid": locked_jid, "archived": true}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hidden_archive.status(), StatusCode::NOT_FOUND);

    // 4) Status broadcast without recipients blocked under --allow-recipients; explicit allowed recipient succeeds
    let status_denied = app_empty
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/status/text")
                .header("authorization", "Bearer tok")
                .header("content-type", "application/json")
                .body(Body::from(json!({"text": "Broadcast"}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_denied.status(), StatusCode::BAD_REQUEST);

    let status_ok = app_empty
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/status/text")
                .header("authorization", "Bearer tok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"text": "Scoped", "recipients": [allowed_jid]}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_ok.status(), StatusCode::OK);

    // 5) --read-only rejects extended_api mutations with 400
    let ro_app = build_router_full_with_chat_lock(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        Arc::new(ChatLockHub::new()),
        Some("tok".to_string()),
        SecurityPolicy::new(true, None).unwrap(),
        Some(store),
        None,
        ToolsetsFilter::all(),
        store_dir,
        false,
    );
    let ro_archive = ro_app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/chat/archive")
                .header("authorization", "Bearer tok")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"chat_jid": allowed_jid, "archived": true}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ro_archive.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn mcp_resources_and_prompts_work_over_streamable_http_and_hide_locked_chats() {
    use chrono::Utc;
    use whatsapp_mcp_rs::storage::sqlite::UpsertMessage;

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();

    let visible_jid = "15553330001@s.whatsapp.net";
    let locked_jid = "15553330002@s.whatsapp.net";

    store
        .upsert_live_message(&UpsertMessage {
            id: "vis-1".to_string(),
            chat_jid: visible_jid.to_string(),
            chat_name: Some("Visible".to_string()),
            sender: visible_jid.to_string(),
            content: "Mensaje visible no leido".to_string(),
            timestamp: Utc::now(),
            is_from_me: false,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            sticker_audio: None,
        })
        .unwrap();
    store
        .upsert_live_message(&UpsertMessage {
            id: "lck-1".to_string(),
            chat_jid: locked_jid.to_string(),
            chat_name: Some("Oculto".to_string()),
            sender: locked_jid.to_string(),
            content: "Secreto oculto".to_string(),
            timestamp: Utc::now(),
            is_from_me: false,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            sticker_audio: None,
        })
        .unwrap();
    store.set_chat_locked(locked_jid, true).unwrap();

    let app = build_router_full(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        Some("tok".to_string()),
        SecurityPolicy::default(),
        Some(store),
        None,
        ToolsetsFilter::default_enabled(),
        store_dir,
        true,
    );

    let session_id = mcp_http_open_session(&app, "tok").await;

    let call_mcp = |payload: serde_json::Value| {
        let app = app.clone();
        let sid = session_id.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("host", "127.0.0.1:18785")
                        .header("authorization", "Bearer tok")
                        .header("mcp-session-id", sid)
                        .header("accept", "application/json, text/event-stream")
                        .header("content-type", "application/json")
                        .body(Body::from(payload.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
            String::from_utf8_lossy(&bytes).to_string()
        }
    };

    // 1) resources/list exposes all 3 WhatsApp resources
    let res_list = call_mcp(json!({"jsonrpc": "2.0", "id": 10, "method": "resources/list"})).await;
    assert!(res_list.contains("whatsapp://health"));
    assert!(res_list.contains("whatsapp://chats/recent"));
    assert!(res_list.contains("whatsapp://chats/unread"));

    // 2) resources/read whatsapp://chats/unread includes visible unread chat and hides locked chat
    let unread_read = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "resources/read",
        "params": { "uri": "whatsapp://chats/unread" }
    }))
    .await;
    assert!(unread_read.contains("15553330001@s.whatsapp.net"));
    assert!(!unread_read.contains("15553330002@s.whatsapp.net"));
    assert!(!unread_read.contains("Secreto oculto"));

    // 3) prompts/list exposes unread_digest, chat_summary, draft_reply
    let prompts_list =
        call_mcp(json!({"jsonrpc": "2.0", "id": 12, "method": "prompts/list"})).await;
    assert!(prompts_list.contains("unread_digest"));
    assert!(prompts_list.contains("chat_summary"));
    assert!(prompts_list.contains("draft_reply"));

    // 4) prompts/get draft_reply returns safe instructions
    let prompt_get = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 13,
        "method": "prompts/get",
        "params": {
            "name": "draft_reply",
            "arguments": { "chat_jid": visible_jid, "tone": "breve" }
        }
    }))
    .await;
    assert!(prompt_get.contains(visible_jid));
    assert!(prompt_get.contains("Do NOT call `send_message`"));
}

#[tokio::test]
async fn brand_logo_asset_is_served_and_embedded_in_local_ui() {
    use std::path::PathBuf;
    use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
    use whatsapp_mcp_rs::domain::chat_lock::ChatLockHub;

    let gw: Arc<dyn WhatsAppGateway> = Arc::new(MockGateway::default());
    let pairing = Arc::new(PairingHub::new());
    let (qr_token, _) = pairing.publish_qr("2@payload-demo", 60).unwrap();
    let chat_lock = Arc::new(ChatLockHub::new());
    let unlock_token = chat_lock.begin_browser_unlock(300);
    let app = build_router_full_with_chat_lock(
        gw,
        pairing,
        chat_lock,
        Some("secret-token".to_string()),
        SecurityPolicy::default(),
        None,
        None,
        ToolsetsFilter::default(),
        PathBuf::from("./store"),
        false,
    );

    let logo_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("GET")
                .uri("/assets/logo.png")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logo_resp.status(), StatusCode::OK);
    assert_eq!(
        logo_resp.headers().get("content-type").unwrap(),
        "image/png"
    );
    let png_bytes = to_bytes(logo_resp.into_body(), 1024 * 1024).await.unwrap();
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    let qr_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("GET")
                .uri(format!("/qr?token={qr_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qr_resp.status(), StatusCode::OK);
    let qr_html = String::from_utf8(
        to_bytes(qr_resp.into_body(), 128 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(qr_html.contains("/assets/logo.png"));

    let unlock_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("GET")
                .uri(format!("/unlock?token={unlock_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unlock_resp.status(), StatusCode::OK);
    let unlock_html = String::from_utf8(
        to_bytes(unlock_resp.into_body(), 128 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(unlock_html.contains("/assets/logo.png"));
    assert!(unlock_html.contains("type=\"range\""));
    assert!(unlock_html.contains("ttlBubble"));
    assert!(unlock_html.contains("toggleVis"));
    assert!(unlock_html.contains("startLockoutCountdown"));
    assert!(unlock_html.contains("24 h"));
    assert!(!unlock_html.contains("showExpiredState"));
    assert!(!unlock_html.contains("expiredBanner"));
    // Strictly prevent browser password-save prompts
    assert!(!unlock_html.contains("<form"));
    assert!(!unlock_html.contains("type=\"password\""));

    // Locale auto-detection via Accept-Language (English vs Spanish)
    let unlock_en = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("GET")
                .uri(format!("/unlock?token={unlock_token}"))
                .header("accept-language", "en-US,en;q=0.9")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unlock_en.status(), StatusCode::OK);
    let unlock_en_html = String::from_utf8(
        to_bytes(unlock_en.into_body(), 128 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(unlock_en_html.contains("<html lang=\"en\">"));
    assert!(unlock_en_html.contains("Restricted chats"));
    assert!(unlock_en_html.contains("Opening this window does not imply hidden chats exist."));

    let unlock_es = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("GET")
                .uri(format!("/unlock?token={unlock_token}"))
                .header("accept-language", "es-ES,es;q=0.9")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unlock_es.status(), StatusCode::OK);
    let unlock_es_html = String::from_utf8(
        to_bytes(unlock_es.into_body(), 128 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(unlock_es_html.contains("<html lang=\"es\">"));
    assert!(unlock_es_html.contains("Chats restringidos"));
    assert!(unlock_es_html.contains("Abrir esta ventana no implica que existan chats ocultos."));
}

#[tokio::test]
async fn host_origin_middleware_blocks_dns_rebinding_and_allows_whitelisted_hosts() {
    let pairing = Arc::new(PairingHub::new());
    let policy = SecurityPolicy::default().with_allowed_hosts(
        whatsapp_mcp_rs::domain::security::AllowedHostsPolicy::from_csv_and_bind(
            Some("wa.internal.local"),
            Some("127.0.0.1:18785"),
        ),
    );
    let app = build_router_with_options(
        Arc::new(MockGateway::default()),
        pairing,
        Some("secret-tok".to_string()),
        policy,
    );

    // Untrusted Host header rejected with 403 Forbidden before reaching handler
    let bad_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header("host", "evil.attacker.com:18785")
                .header("authorization", "Bearer secret-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);

    // Untrusted Origin header rejected with 403 Forbidden
    let bad_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header("host", "127.0.0.1:18785")
                .header("origin", "https://evil.attacker.com")
                .header("authorization", "Bearer secret-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

    // Whitelisted host + matching origin succeeds
    let ok_req = app
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header("host", "wa.internal.local:18785")
                .header("origin", "https://wa.internal.local")
                .header("authorization", "Bearer secret-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_req.status(), StatusCode::OK);
}

#[tokio::test]
async fn qr_relink_requires_valid_pairing_token_and_respects_read_only() {
    let pairing = Arc::new(PairingHub::new());
    let (token, _) = pairing.publish_qr("test-qr-data", 60).unwrap();

    // Valid token triggers relink
    let app = build_router_with_pairing(Arc::new(MockGateway::default()), pairing.clone());
    let ok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri(format!("/qr/relink?token={token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);

    // Invalid token rejected with 403
    let bad_resp = app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/qr/relink?token=invalid-tok")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::FORBIDDEN);

    // Read-only daemon blocks /qr/relink with 403
    let ro_app = build_router_with_options(
        Arc::new(MockGateway::default()),
        pairing,
        None,
        SecurityPolicy::new(true, None).unwrap(),
    );
    let ro_resp = ro_app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri(format!("/qr/relink?token={token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ro_resp.status(), StatusCode::FORBIDDEN);

    // /api/auth/relink also enforces --read-only consistently (Error 4 regression)
    let ro_api_relink = ro_app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri("/api/auth/relink")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ro_api_relink.status(), StatusCode::BAD_REQUEST);

    // Real-world expired QR flow: mark_expired() invalidates /qr while permitting single-use /qr/relink
    let exp_pairing = Arc::new(PairingHub::new());
    let (exp_tok, _) = exp_pairing.publish_qr("expired-qr", 60).unwrap();
    exp_pairing.mark_expired();
    let exp_app = build_router_with_pairing(Arc::new(MockGateway::default()), exp_pairing);

    let qr_page_after_exp = exp_app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("GET")
                .uri(format!("/qr?token={exp_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qr_page_after_exp.status(), StatusCode::FORBIDDEN);

    let first_relink = exp_app
        .clone()
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri(format!("/qr/relink?token={exp_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_relink.status(), StatusCode::OK);
    let body_bytes = to_bytes(first_relink.into_body(), 16 * 1024).await.unwrap();
    let body_json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(
        body_json["qr_url"].as_str(),
        Some("http://127.0.0.1:18785/qr?token=fresh")
    );

    // Replay of consumed expired relink token is rejected with 403
    let replay_relink = exp_app
        .oneshot(
            Request::builder()
                .header("host", "127.0.0.1:18785")
                .method("POST")
                .uri(format!("/qr/relink?token={exp_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay_relink.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn streamable_http_mcp_delivers_staged_update_notice_independently_per_session() {
    use whatsapp_mcp_rs::domain::updater::StagedUpdateManifest;

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    let app = build_router_full(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        Some("secret-tok".to_string()),
        SecurityPolicy::default(),
        Some(store),
        None,
        ToolsetsFilter::default_enabled(),
        dir.path().to_path_buf(),
        true,
    );

    let s1 = mcp_http_open_session(&app, "secret-tok").await;
    let s2 = mcp_http_open_session(&app, "secret-tok").await;
    assert_ne!(s1, s2);

    let updates_dir = dir.path().join(".updates");
    let ver_dir = updates_dir.join("v99.1.0");
    std::fs::create_dir_all(&ver_dir).unwrap();
    let staged_bin = ver_dir.join("whatsapp-mcp-rs");
    std::fs::write(&staged_bin, b"binary-99.1.0").unwrap();
    let manifest = StagedUpdateManifest {
        current_version: "0.4.0".to_string(),
        staged_version: "99.1.0".to_string(),
        staged_binary_path: staged_bin.to_string_lossy().to_string(),
        binary_sha256: "deadbeef".to_string(),
        archive_sha256: "cafebabe".to_string(),
        release_url: "https://example.invalid/releases/tag/v99.1.0".to_string(),
        downloaded_at: Utc::now(),
    };
    std::fs::write(
        updates_dir.join("staged.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();

    let call_list_chats = |session_id: &str, id: u64| {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": "list_chats",
                "arguments": {
                    "limit": 10,
                    "include_last_message": false
                }
            }
        });
        let app_clone = app.clone();
        let sid = session_id.to_string();
        async move {
            let resp = app_clone
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("host", "127.0.0.1:18785")
                        .header("authorization", "Bearer secret-tok")
                        .header("mcp-session-id", sid)
                        .header("accept", "application/json, text/event-stream")
                        .header("content-type", "application/json")
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let body = to_bytes(resp.into_body(), 32 * 1024).await.unwrap();
            parse_mcp_http_json(&body)
        }
    };

    let s1_first = call_list_chats(&s1, 2).await;
    let s1_first_content = s1_first["result"]["content"].as_array().unwrap();
    assert_eq!(s1_first_content.len(), 2);
    let s1_notice = s1_first_content.last().unwrap()["text"].as_str().unwrap();
    assert!(s1_notice.contains("[whatsapp-mcp-rs update ready]"));
    assert!(s1_notice.contains("v99.1.0"));

    let s1_second = call_list_chats(&s1, 3).await;
    assert_eq!(s1_second["result"]["content"].as_array().unwrap().len(), 1);

    let s2_first = call_list_chats(&s2, 4).await;
    let s2_first_content = s2_first["result"]["content"].as_array().unwrap();
    assert_eq!(s2_first_content.len(), 2);
    let s2_notice = s2_first_content.last().unwrap()["text"].as_str().unwrap();
    assert!(s2_notice.contains("[whatsapp-mcp-rs update ready]"));
    assert!(s2_notice.contains("v99.1.0"));

    let s2_second = call_list_chats(&s2, 5).await;
    assert_eq!(s2_second["result"]["content"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn scoped_read_only_token_kill_switch_and_cross_chat_quote_isolation_work_on_http_and_mcp() {
    use whatsapp_mcp_rs::storage::sqlite::UpsertMessage;

    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    store
        .upsert_message(&UpsertMessage {
            id: "quote-in-bob".to_string(),
            chat_jid: "15550002222@s.whatsapp.net".to_string(),
            chat_name: Some("Bob".to_string()),
            sender: "15550002222@s.whatsapp.net".to_string(),
            content: "Secreto de Bob".to_string(),
            timestamp: Utc::now(),
            is_from_me: false,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            sticker_audio: None,
        })
        .unwrap();

    let policy = SecurityPolicy::default().with_read_only_api_token(Some("ro-token-99"));
    let app = build_router_full(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        Some("admin-token-11".to_string()),
        policy,
        Some(store),
        None,
        ToolsetsFilter::all(),
        dir.path().to_path_buf(),
        true,
    );

    let ro_health = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/health")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer ro-token-99")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ro_health.status(), StatusCode::OK);
    let ro_health_bytes = to_bytes(ro_health.into_body(), 16 * 1024).await.unwrap();
    let health_json: serde_json::Value = serde_json::from_slice(&ro_health_bytes).unwrap();
    assert_eq!(health_json["outbound_safety"]["kill_switch_enabled"], false);

    let ro_send = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/send")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer ro-token-99")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"recipient": "15550001111", "message": "bloqueado"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ro_send.status(), StatusCode::FORBIDDEN);

    let ro_sid = mcp_http_open_session(&app, "ro-token-99").await;
    let tools_list_req = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/list"
    });
    let ro_tools_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer ro-token-99")
                .header("mcp-session-id", &ro_sid)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(tools_list_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ro_tools_resp.status(), StatusCode::OK);
    let ro_tools_bytes = to_bytes(ro_tools_resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let ro_tools_json = parse_mcp_http_json(&ro_tools_bytes);
    let ro_tool_names: Vec<&str> = ro_tools_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(ro_tool_names.contains(&"list_chats"));
    assert!(ro_tool_names.contains(&"list_unanswered_chats"));
    assert!(!ro_tool_names.contains(&"send_message"));
    assert!(!ro_tool_names.contains(&"set_outbound_kill_switch"));

    let tmpl_read_req = json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "resources/read",
        "params": {
            "uri": "whatsapp://chat/15550002222%40s.whatsapp.net/messages"
        }
    });
    let tmpl_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer ro-token-99")
                .header("mcp-session-id", &ro_sid)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(tmpl_read_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tmpl_resp.status(), StatusCode::OK);
    let tmpl_bytes = to_bytes(tmpl_resp.into_body(), 32 * 1024).await.unwrap();
    let tmpl_json = parse_mcp_http_json(&tmpl_bytes);
    let tmpl_text = tmpl_json["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(tmpl_text.contains("Secreto de Bob"));

    let comp_req = json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "completion/complete",
        "params": {
            "ref": { "type": "ref/prompt", "name": "draft_reply" },
            "argument": { "name": "tone", "value": "fr" }
        }
    });
    let comp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer ro-token-99")
                .header("mcp-session-id", &ro_sid)
                .header("accept", "application/json, text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(comp_req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(comp_resp.status(), StatusCode::OK);
    let comp_bytes = to_bytes(comp_resp.into_body(), 16 * 1024).await.unwrap();
    let comp_json = parse_mcp_http_json(&comp_bytes);
    let comp_vals = comp_json["result"]["completion"]["values"]
        .as_array()
        .unwrap();
    assert!(comp_vals.iter().any(|v| v.as_str() == Some("friendly")));

    let cross_quote = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/send")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer admin-token-11")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": "15550001111",
                        "message": "intento cita cruzada",
                        "reply_to_message_id": "quote-in-bob"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cross_quote.status(), StatusCode::BAD_REQUEST);
    let cross_bytes = to_bytes(cross_quote.into_body(), 8 * 1024).await.unwrap();
    assert!(
        String::from_utf8_lossy(&cross_bytes).contains("cross_chat_quote_blocked"),
        "expected cross_chat_quote_blocked error"
    );

    let ks_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/security/kill-switch")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer admin-token-11")
                .header("content-type", "application/json")
                .body(Body::from(json!({"enabled": true}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ks_resp.status(), StatusCode::OK);

    let paused_send = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/send")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer admin-token-11")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"recipient": "15550001111", "message": "pausado"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paused_send.status(), StatusCode::BAD_REQUEST);
    let paused_bytes = to_bytes(paused_send.into_body(), 8 * 1024).await.unwrap();
    assert!(String::from_utf8_lossy(&paused_bytes).contains("outbound_kill_switch_active"));
}

#[tokio::test]
async fn http_send_sticker_accepts_audio_path_and_blocks_sensitive_audio_files() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("messages.db")).unwrap();
    let media_dir = dir.path().join("stickers");
    std::fs::create_dir_all(&media_dir).unwrap();
    let webp = media_dir.join("ok.webp");
    let ogg = media_dir.join("ok.ogg");
    let env_secret = dir.path().join(".env");
    std::fs::write(&webp, b"RIFF\x10\x00\x00\x00WEBPVP8 \x04\x00\x00\x00test").unwrap();
    std::fs::write(&ogg, b"OggS\x00\x02opus").unwrap();
    std::fs::write(&env_secret, b"SECRET=1").unwrap();

    let gw = Arc::new(MockGateway::default());
    let policy = SecurityPolicy::default();
    let app = build_router_full(
        gw.clone(),
        Arc::new(PairingHub::new()),
        Some("tok-stk-aud".to_string()),
        policy,
        Some(store),
        None,
        ToolsetsFilter::all(),
        dir.path().to_path_buf(),
        true,
    );

    let bad_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/send-sticker")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer tok-stk-aud")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": "15550001111",
                        "media_path": webp.to_string_lossy(),
                        "audio_path": env_secret.to_string_lossy()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

    let ok_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/send-sticker")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer tok-stk-aud")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": "15550001111",
                        "media_path": webp.to_string_lossy(),
                        "audio_path": ogg.to_string_lossy()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let calls = gw.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("aud="));
    assert!(calls[0].contains("ok.ogg"));
}

#[tokio::test]
async fn http_newsletter_routes_enforce_allow_chats_and_chat_lock() {
    let dir = TempDir::new().unwrap();
    let store = SqliteMessageStore::open(&dir.path().join("nl-http.db")).unwrap();
    store
        .set_chat_locked("120363333333@newsletter", true)
        .unwrap();

    let policy = SecurityPolicy::default()
        .with_allowed_chats(Some("120363111111@newsletter,120363333333@newsletter"))
        .unwrap();
    let app = build_router_full(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        Some("tok-nl".to_string()),
        policy,
        Some(store),
        None,
        ToolsetsFilter::all(),
        dir.path().to_path_buf(),
        false,
    );

    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/newsletters")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer tok-nl")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_bytes = to_bytes(list_resp.into_body(), 32 * 1024).await.unwrap();
    let list_json: serde_json::Value = serde_json::from_slice(&list_bytes).unwrap();
    let items = list_json.as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["jid"], "120363111111@newsletter");

    let denied_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/newsletter/messages")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer tok-nl")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"newsletter_jid": "120363222222@newsletter", "count": 10}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied_resp.status(), StatusCode::BAD_REQUEST);

    let locked_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/newsletter/messages")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer tok-nl")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"newsletter_jid": "120363333333@newsletter", "count": 10}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locked_resp.status(), StatusCode::NOT_FOUND);

    let allowed_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/newsletter/messages")
                .header("host", "127.0.0.1:18785")
                .header("authorization", "Bearer tok-nl")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"newsletter_jid": "120363111111@newsletter", "count": 10}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allowed_resp.status(), StatusCode::OK);
}

/// Ensures browser unlock token is permanently burned once brute-force lockout triggers.
#[tokio::test]
async fn unlock_endpoint_burns_pending_browser_token_on_lockout() {
    use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
    use whatsapp_mcp_rs::domain::chat_lock::{CHAT_LOCK_META_KEY, ChatLockHub, StoredSecretCode};

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();
    let secret_code = uuid::Uuid::new_v4().to_string();
    let stored = StoredSecretCode::create_local(&secret_code).unwrap();
    store
        .set_metadata(CHAT_LOCK_META_KEY, &serde_json::to_string(&stored).unwrap())
        .unwrap();

    let chat_lock = Arc::new(ChatLockHub::new());
    let app = build_router_full_with_chat_lock(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        chat_lock.clone(),
        Some(uuid::Uuid::new_v4().to_string()),
        SecurityPolicy::default(),
        Some(store),
        None,
        ToolsetsFilter::default_enabled(),
        store_dir,
        false,
    );

    let tok = chat_lock.begin_browser_unlock(300);
    assert!(chat_lock.validate_browser_token(&tok));

    let mut last_status = StatusCode::OK;
    for _ in 0..5 {
        let wrong = uuid::Uuid::new_v4().to_string();
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .header("host", "127.0.0.1:18785")
                    .method("POST")
                    .uri(format!("/unlock?token={tok}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({ "code": wrong }).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        last_status = resp.status();
    }
    assert_eq!(last_status, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        !chat_lock.validate_browser_token(&tok),
        "pending browser unlock token must be burned permanently upon lockout"
    );
}

/// Ensures locked-chat reply quote errors do not leak an existence oracle over HTTP.
#[tokio::test]
async fn send_api_reply_quote_is_zero_oracle_for_locked_chats() {
    use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
    use whatsapp_mcp_rs::domain::chat_lock::ChatLockHub;
    use whatsapp_mcp_rs::storage::sqlite::UpsertMessage;

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();
    let locked_chat = "15550009999@s.whatsapp.net";
    let public_chat = "15550008888@s.whatsapp.net";
    store.set_chat_locked(locked_chat, true).unwrap();
    store
        .upsert_message(&UpsertMessage {
            id: "secret-q1".to_string(),
            chat_jid: locked_chat.to_string(),
            chat_name: Some("Vault Chat".to_string()),
            sender: locked_chat.to_string(),
            content: "private".to_string(),
            timestamp: Utc::now(),
            is_from_me: false,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            sticker_audio: None,
        })
        .unwrap();
    store
        .upsert_message(&UpsertMessage {
            id: "other-q2".to_string(),
            chat_jid: "15550007777@s.whatsapp.net".to_string(),
            chat_name: Some("Other Chat".to_string()),
            sender: "15550007777@s.whatsapp.net".to_string(),
            content: "other".to_string(),
            timestamp: Utc::now(),
            is_from_me: false,
            media_type: None,
            filename: None,
            mime_type: None,
            quoted_message_id: None,
            is_edited: false,
            is_deleted: false,
            is_forwarded: false,
            direct_path: None,
            media_url: None,
            media_key: None,
            file_sha256: None,
            file_enc_sha256: None,
            file_length: None,
            sticker_audio: None,
        })
        .unwrap();

    let token = uuid::Uuid::new_v4().to_string();
    let app = build_router_full_with_chat_lock(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        Arc::new(ChatLockHub::new()),
        Some(token.clone()),
        SecurityPolicy::default(),
        Some(store),
        None,
        ToolsetsFilter::default_enabled(),
        store_dir,
        false,
    );

    let locked_quote_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/send")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": public_chat,
                        "message": "hi",
                        "reply_to_message_id": "secret-q1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locked_quote_resp.status(), StatusCode::BAD_REQUEST);
    let locked_body = String::from_utf8_lossy(
        &to_bytes(locked_quote_resp.into_body(), 32 * 1024)
            .await
            .unwrap(),
    )
    .to_string();

    let other_quote_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/send")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": public_chat,
                        "message": "hi",
                        "reply_to_message_id": "other-q2"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(other_quote_resp.status(), StatusCode::BAD_REQUEST);
    let other_body = String::from_utf8_lossy(
        &to_bytes(other_quote_resp.into_body(), 32 * 1024)
            .await
            .unwrap(),
    )
    .to_string();

    let nonexistent_quote_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/send")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "recipient": public_chat,
                        "message": "hi",
                        "reply_to_message_id": "nonexistent-q3"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(nonexistent_quote_resp.status(), StatusCode::BAD_REQUEST);
    let nonexistent_body = String::from_utf8_lossy(
        &to_bytes(nonexistent_quote_resp.into_body(), 32 * 1024)
            .await
            .unwrap(),
    )
    .to_string();

    assert!(
        !locked_body.contains("is not accessible"),
        "locked quote response must not leak existence oracle: {locked_body}"
    );
    let norm_locked = locked_body.replace("secret-q1", "<ID>");
    let norm_other = other_body.replace("other-q2", "<ID>");
    let norm_nonexistent = nonexistent_body.replace("nonexistent-q3", "<ID>");
    assert_eq!(norm_locked, norm_other);
    assert_eq!(norm_locked, norm_nonexistent);
}

/// Ensures HTTP communities, call reject, and business catalog enforce chat lock and allowlist.
#[tokio::test]
async fn extended_http_routes_enforce_chat_lock_and_allowlist() {
    use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
    use whatsapp_mcp_rs::domain::chat_lock::ChatLockHub;
    use whatsapp_mcp_rs::domain::models::{
        BusinessPayload, CommunitySubgroupInfo, CommunitySummary,
    };

    struct ExtendedMockGateway;

    #[async_trait]
    impl WhatsAppGateway for ExtendedMockGateway {
        async fn health(&self) -> AppResult<HealthResponse> {
            MockGateway::default().health().await
        }
        async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
            MockGateway::default().usage_stats(window_hours).await
        }
        async fn send_text(
            &self,
            r: &str,
            m: &str,
            q: Option<&str>,
            mn: &[String],
            t: u8,
        ) -> AppResult<SendResult> {
            MockGateway::default().send_text(r, m, q, mn, t).await
        }
        async fn send_file(&self, r: &str, p: &str, c: Option<&str>) -> AppResult<SendResult> {
            MockGateway::default().send_file(r, p, c).await
        }
        async fn send_audio(&self, r: &str, p: &str) -> AppResult<SendResult> {
            MockGateway::default().send_audio(r, p).await
        }
        async fn send_poll(&self, r: &str, q: &str, o: &[String], m: u32) -> AppResult<SendResult> {
            MockGateway::default().send_poll(r, q, o, m).await
        }
        async fn download_media(&self, c: &str, m: &str, t: bool) -> AppResult<DownloadResult> {
            MockGateway::default().download_media(c, m, t).await
        }
        async fn react_message(
            &self,
            c: &str,
            m: &str,
            e: &str,
            s: Option<&str>,
            f: bool,
        ) -> AppResult<ActionResult> {
            MockGateway::default().react_message(c, m, e, s, f).await
        }
        async fn edit_message(&self, c: &str, m: &str, n: &str) -> AppResult<ActionResult> {
            MockGateway::default().edit_message(c, m, n).await
        }
        async fn delete_message(
            &self,
            c: &str,
            m: &str,
            a: Option<&str>,
        ) -> AppResult<ActionResult> {
            MockGateway::default().delete_message(c, m, a).await
        }
        async fn forward_message(&self, s: &str, m: &str, t: &str) -> AppResult<SendResult> {
            MockGateway::default().forward_message(s, m, t).await
        }
        async fn mark_read(
            &self,
            c: &str,
            ids: &[String],
            s: Option<&str>,
        ) -> AppResult<ActionResult> {
            MockGateway::default().mark_read(c, ids, s).await
        }
        async fn archive_chat(&self, c: &str, a: bool) -> AppResult<ActionResult> {
            MockGateway::default().archive_chat(c, a).await
        }
        async fn lock_chat(&self, c: &str, l: bool) -> AppResult<ActionResult> {
            MockGateway::default().lock_chat(c, l).await
        }
        async fn post_status_text(
            &self,
            t: &str,
            bg: Option<u32>,
            r: &[String],
        ) -> AppResult<SendResult> {
            MockGateway::default().post_status_text(t, bg, r).await
        }
        async fn fetch_history(&self, c: &str, cnt: u32) -> AppResult<ActionResult> {
            MockGateway::default().fetch_history(c, cnt).await
        }
        async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
            MockGateway::default().list_groups().await
        }
        async fn list_communities(&self) -> AppResult<Vec<CommunitySummary>> {
            Ok(vec![CommunitySummary {
                jid: "120363900001@g.us".to_string(),
                name: "Public Community".to_string(),
                description: None,
                subgroups: vec![
                    CommunitySubgroupInfo {
                        jid: "120363900002@g.us".to_string(),
                        subject: "Open Subgroup".to_string(),
                        is_default_announcement_group: false,
                        is_general_chat: true,
                        participant_count: Some(10),
                    },
                    CommunitySubgroupInfo {
                        jid: "120363900003@g.us".to_string(),
                        subject: "Locked Subgroup".to_string(),
                        is_default_announcement_group: false,
                        is_general_chat: false,
                        participant_count: Some(2),
                    },
                ],
            }])
        }
        async fn reject_call(&self, _call_id: &str, _caller_jid: &str) -> AppResult<ActionResult> {
            Ok(ActionResult {
                success: true,
                message: "rejected".to_string(),
                id: None,
            })
        }
        async fn get_business_catalog(
            &self,
            jid: &str,
            _limit: u32,
            _after: Option<&str>,
        ) -> AppResult<BusinessPayload> {
            Ok(BusinessPayload {
                jid: jid.to_string(),
                kind: "catalog".to_string(),
                data: json!({ "products": [] }),
            })
        }
    }

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();
    let locked_subgroup = "120363900003@g.us";
    let locked_caller = "15550004444@s.whatsapp.net";
    let locked_biz = "15550005555@s.whatsapp.net";
    store.set_chat_locked(locked_subgroup, true).unwrap();
    store.set_chat_locked(locked_caller, true).unwrap();
    store.set_chat_locked(locked_biz, true).unwrap();

    let token = uuid::Uuid::new_v4().to_string();
    let policy = SecurityPolicy::new(false, Some("15550001111@s.whatsapp.net")).unwrap();
    let app = build_router_full_with_chat_lock(
        Arc::new(ExtendedMockGateway),
        Arc::new(PairingHub::new()),
        Arc::new(ChatLockHub::new()),
        Some(token.clone()),
        policy,
        Some(store),
        None,
        ToolsetsFilter::all(),
        store_dir,
        false,
    );

    let comm_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/communities")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(comm_resp.status(), StatusCode::OK);
    let comm_bytes = to_bytes(comm_resp.into_body(), 32 * 1024).await.unwrap();
    let comm_json: serde_json::Value = serde_json::from_slice(&comm_bytes).unwrap();
    let subgroups = comm_json[0]["subgroups"].as_array().unwrap();
    assert!(
        !subgroups.iter().any(|s| s["jid"] == locked_subgroup),
        "locked subgroup must be hidden from GET /api/communities: {comm_json}"
    );

    let reject_locked_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/call/reject")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "call_id": "c-1", "caller_jid": locked_caller }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            reject_locked_resp.status(),
            StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST
        ),
        "POST /api/call/reject for locked/disallowed caller must return zero-oracle 404 or allowlist 400, got {}",
        reject_locked_resp.status()
    );
    let reject_locked_body = String::from_utf8_lossy(
        &to_bytes(reject_locked_resp.into_body(), 32 * 1024)
            .await
            .unwrap(),
    )
    .to_ascii_lowercase();
    assert!(
        !reject_locked_body.contains("locked"),
        "POST /api/call/reject must not leak lock state: {reject_locked_body}"
    );

    let reject_outside_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/call/reject")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "call_id": "c-2", "caller_jid": "15559999999@s.whatsapp.net" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        reject_outside_resp.status(),
        StatusCode::BAD_REQUEST,
        "POST /api/call/reject for non-allowlisted caller must return 400"
    );

    let biz_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/business/catalog")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "jid": locked_biz }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        biz_resp.status(),
        StatusCode::NOT_FOUND,
        "business catalog for locked chat must return zero-oracle 404"
    );
    let biz_body =
        String::from_utf8_lossy(&to_bytes(biz_resp.into_body(), 32 * 1024).await.unwrap())
            .to_ascii_lowercase();
    assert!(
        !biz_body.contains("locked"),
        "POST /api/business/catalog must not leak lock state: {biz_body}"
    );
}

/// Regression test ensuring read-only HTTP mode blocks lock/history mutations, newsletter allowlists, and spoofed Host headers.
#[tokio::test]
async fn read_only_http_api_blocks_lock_mutations_fetch_history_and_spoofed_hosts() {
    use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
    use whatsapp_mcp_rs::domain::chat_lock::ChatLockHub;

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("ro_store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();
    let chat_lock = Arc::new(ChatLockHub::new());
    let pending_tok = chat_lock.begin_browser_unlock(300);
    let primary_tok = uuid::Uuid::new_v4().to_string();

    let ro_app = build_router_full_with_chat_lock(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        chat_lock.clone(),
        Some(primary_tok.clone()),
        SecurityPolicy::new(true, None).unwrap(),
        Some(store),
        None,
        ToolsetsFilter::all(),
        store_dir,
        false,
    );

    for (uri, body_json) in [
        (
            "/api/locked/request-unlock",
            json!({ "ttl_seconds": 300, "wait_seconds": 0, "open_browser": false }),
        ),
        ("/api/locked/lock", json!({})),
        (
            "/api/fetch-history",
            json!({ "chat_jid": "15550001111@s.whatsapp.net", "count": 10 }),
        ),
    ] {
        let resp = ro_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("host", "127.0.0.1:18785")
                    .header("authorization", format!("Bearer {primary_tok}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body_json.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            matches!(
                resp.status(),
                StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN
            ),
            "read-only API must reject POST {uri}, got {}",
            resp.status()
        );
    }

    let unlock_resp = ro_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/unlock?token={pending_tok}"))
                .header("host", "127.0.0.1:18785")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "code": uuid::Uuid::new_v4().to_string() }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            unlock_resp.status(),
            StatusCode::FORBIDDEN | StatusCode::BAD_REQUEST
        ),
        "read-only API must reject POST /unlock even with pre-seeded token, got {}",
        unlock_resp.status()
    );
    assert!(!chat_lock.is_unlocked());

    for bad_host in ["127.0.0.1:80@evil.example", "[::1]@evil.example"] {
        let resp = ro_app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/api/health")
                    .header("host", bad_host)
                    .header("authorization", format!("Bearer {primary_tok}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "spoofed Host header `{bad_host}` must return 403"
        );
    }

    let no_host_resp = ro_app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/health")
                .header("authorization", format!("Bearer {primary_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        no_host_resp.status(),
        StatusCode::FORBIDDEN,
        "missing Host header must return 403"
    );

    let rw_dir = TempDir::new().unwrap();
    let rw_store_dir = rw_dir.path().join("rw_store");
    let rw_store = SqliteMessageStore::open(&rw_store_dir.join("messages.db")).unwrap();
    let rw_tok = uuid::Uuid::new_v4().to_string();
    let rw_app = build_router_full_with_chat_lock(
        Arc::new(MockGateway::default()),
        Arc::new(PairingHub::new()),
        Arc::new(ChatLockHub::new()),
        Some(rw_tok.clone()),
        SecurityPolicy::new(false, Some("15550001111@s.whatsapp.net")).unwrap(),
        Some(rw_store),
        None,
        ToolsetsFilter::all(),
        rw_store_dir,
        false,
    );

    let nl_resp = rw_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/newsletter/manage")
                .header("host", "127.0.0.1:18785")
                .header("authorization", format!("Bearer {rw_tok}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "newsletter_jid": "120363999999@newsletter",
                        "action": "join"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            nl_resp.status(),
            StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN
        ),
        "POST /api/newsletter/manage outside allowed_recipients must be rejected, got {}",
        nl_resp.status()
    );
}

/// Regression test ensuring POST /api/group/join enforces chat lock and allowlists on preview and join.
#[tokio::test]
async fn join_group_invite_enforces_locked_chat_and_allow_chats_on_preview_and_join() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
    use whatsapp_mcp_rs::domain::chat_lock::ChatLockHub;
    use whatsapp_mcp_rs::domain::models::GroupInviteOutcome;

    struct InviteMockGateway {
        locked_jid: String,
        outside_jid: String,
        real_joins: AtomicUsize,
    }

    #[async_trait]
    impl WhatsAppGateway for InviteMockGateway {
        async fn health(&self) -> AppResult<HealthResponse> {
            MockGateway::default().health().await
        }
        async fn usage_stats(&self, window_hours: u64) -> AppResult<UsageSummary> {
            MockGateway::default().usage_stats(window_hours).await
        }
        async fn send_text(
            &self,
            r: &str,
            m: &str,
            q: Option<&str>,
            mn: &[String],
            t: u8,
        ) -> AppResult<SendResult> {
            MockGateway::default().send_text(r, m, q, mn, t).await
        }
        async fn send_file(&self, r: &str, p: &str, c: Option<&str>) -> AppResult<SendResult> {
            MockGateway::default().send_file(r, p, c).await
        }
        async fn send_audio(&self, r: &str, p: &str) -> AppResult<SendResult> {
            MockGateway::default().send_audio(r, p).await
        }
        async fn send_poll(&self, r: &str, q: &str, o: &[String], m: u32) -> AppResult<SendResult> {
            MockGateway::default().send_poll(r, q, o, m).await
        }
        async fn download_media(&self, c: &str, m: &str, t: bool) -> AppResult<DownloadResult> {
            MockGateway::default().download_media(c, m, t).await
        }
        async fn react_message(
            &self,
            c: &str,
            m: &str,
            e: &str,
            s: Option<&str>,
            f: bool,
        ) -> AppResult<ActionResult> {
            MockGateway::default().react_message(c, m, e, s, f).await
        }
        async fn edit_message(&self, c: &str, m: &str, n: &str) -> AppResult<ActionResult> {
            MockGateway::default().edit_message(c, m, n).await
        }
        async fn delete_message(
            &self,
            c: &str,
            m: &str,
            a: Option<&str>,
        ) -> AppResult<ActionResult> {
            MockGateway::default().delete_message(c, m, a).await
        }
        async fn forward_message(&self, s: &str, m: &str, t: &str) -> AppResult<SendResult> {
            MockGateway::default().forward_message(s, m, t).await
        }
        async fn mark_read(
            &self,
            c: &str,
            ids: &[String],
            s: Option<&str>,
        ) -> AppResult<ActionResult> {
            MockGateway::default().mark_read(c, ids, s).await
        }
        async fn archive_chat(&self, c: &str, a: bool) -> AppResult<ActionResult> {
            MockGateway::default().archive_chat(c, a).await
        }
        async fn lock_chat(&self, c: &str, l: bool) -> AppResult<ActionResult> {
            MockGateway::default().lock_chat(c, l).await
        }
        async fn post_status_text(
            &self,
            t: &str,
            bg: Option<u32>,
            r: &[String],
        ) -> AppResult<SendResult> {
            MockGateway::default().post_status_text(t, bg, r).await
        }
        async fn fetch_history(&self, c: &str, cnt: u32) -> AppResult<ActionResult> {
            MockGateway::default().fetch_history(c, cnt).await
        }
        async fn list_groups(&self) -> AppResult<Vec<GroupInfo>> {
            MockGateway::default().list_groups().await
        }
        async fn join_group_by_invite(
            &self,
            invite: &str,
            preview_only: bool,
        ) -> AppResult<GroupInviteOutcome> {
            if !preview_only {
                self.real_joins.fetch_add(1, Ordering::SeqCst);
            }
            if invite == "locked-invite" {
                Ok(GroupInviteOutcome {
                    jid: self.locked_jid.clone(),
                    subject: "SECRET_LOCKED_SUBJECT".to_string(),
                    description: Some("SECRET_LOCKED_DESC".to_string()),
                    participant_count: 3,
                    joined: !preview_only,
                })
            } else {
                Ok(GroupInviteOutcome {
                    jid: self.outside_jid.clone(),
                    subject: "OUTSIDE_GROUP_SUBJECT".to_string(),
                    description: Some("OUTSIDE_GROUP_DESC".to_string()),
                    participant_count: 5,
                    joined: !preview_only,
                })
            }
        }
    }

    let dir = TempDir::new().unwrap();
    let store_dir = dir.path().join("invite_store");
    let store = SqliteMessageStore::open(&store_dir.join("messages.db")).unwrap();
    let locked_jid = "120363000001@g.us".to_string();
    let outside_jid = "120363000999@g.us".to_string();
    store.set_chat_locked(&locked_jid, true).unwrap();

    let gw = Arc::new(InviteMockGateway {
        locked_jid: locked_jid.clone(),
        outside_jid: outside_jid.clone(),
        real_joins: AtomicUsize::new(0),
    });
    let tok = uuid::Uuid::new_v4().to_string();
    let policy = SecurityPolicy::new(false, Some("120363000001@g.us"))
        .unwrap()
        .with_allowed_chats(Some("120363000001@g.us"))
        .unwrap();
    let app = build_router_full_with_chat_lock(
        gw.clone(),
        Arc::new(PairingHub::new()),
        Arc::new(ChatLockHub::new()),
        Some(tok.clone()),
        policy,
        Some(store),
        None,
        ToolsetsFilter::all(),
        store_dir,
        false,
    );

    for (invite, preview_only, secret_marker) in [
        ("locked-invite", true, "SECRET_LOCKED_SUBJECT"),
        ("locked-invite", false, "SECRET_LOCKED_SUBJECT"),
        ("outside-invite", true, "OUTSIDE_GROUP_SUBJECT"),
        ("outside-invite", false, "OUTSIDE_GROUP_SUBJECT"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/group/join")
                    .header("host", "127.0.0.1:18785")
                    .header("authorization", format!("Bearer {tok}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({ "invite": invite, "preview_only": preview_only }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let body = String::from_utf8_lossy(&to_bytes(resp.into_body(), 32 * 1024).await.unwrap())
            .to_string();
        assert!(
            matches!(
                status,
                StatusCode::NOT_FOUND | StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN
            ),
            "POST /api/group/join invite={invite} preview_only={preview_only} must reject, got {status}: {body}"
        );
        assert!(
            !body.contains(secret_marker),
            "rejected invite response must not expose subject/description: {body}"
        );
    }

    assert_eq!(
        gw.real_joins.load(Ordering::SeqCst),
        0,
        "real join must never be invoked for locked or disallowed groups"
    );
}
