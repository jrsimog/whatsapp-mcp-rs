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
                version_source: VersionSource::AutoSwJs,
                app_version_fallback: false,
                reconnect_attempts: 0,
                started_at: Utc::now(),
                last_connected_at: Some(Utc::now()),
                last_event: Some("connected".to_string()),
                last_error: None,
                remediation_hint: None,
                uptime_seconds: 12,
            },
            store: StoreStats {
                chats: 3,
                messages: 42,
                contacts: 5,
                lid_mappings: 2,
                reactions: 1,
            },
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
