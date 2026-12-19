#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;

use whatsapp_mcp_rs::adapters::http_gateway::HttpWhatsAppGateway;
use whatsapp_mcp_rs::domain::security::{api_token_path, write_active_api_url};
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;

#[derive(Clone)]
struct AuthTestState {
    expected_token: String,
    requests: Arc<AtomicUsize>,
}

async fn spawn_auth_server(expected_token: &str) -> (String, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let state = AuthTestState {
        expected_token: expected_token.to_string(),
        requests: requests.clone(),
    };

    let app = Router::new()
        .route("/api/groups", get(handle_groups))
        .route("/api/send", post(handle_send))
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}"), requests)
}

fn has_valid_bearer(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        == Some(expected)
}

async fn handle_groups(
    State(state): State<AuthTestState>,
    headers: HeaderMap,
) -> (StatusCode, String) {
    state.requests.fetch_add(1, Ordering::SeqCst);
    if !has_valid_bearer(&headers, &state.expected_token) {
        return (
            StatusCode::UNAUTHORIZED,
            json!({ "error": "missing or invalid bearer token" }).to_string(),
        );
    }
    (StatusCode::OK, "[]".to_string())
}

async fn handle_send(
    State(state): State<AuthTestState>,
    headers: HeaderMap,
) -> (StatusCode, String) {
    state.requests.fetch_add(1, Ordering::SeqCst);
    if !has_valid_bearer(&headers, &state.expected_token) {
        return (
            StatusCode::UNAUTHORIZED,
            json!({ "error": "missing or invalid bearer token" }).to_string(),
        );
    }
    (
        StatusCode::OK,
        json!({
            "success": true,
            "message": "sent",
            "message_id": "msg-1",
            "recipient": "15550001111@s.whatsapp.net"
        })
        .to_string(),
    )
}

#[tokio::test]
async fn lazily_loads_api_token_created_after_gateway_startup() {
    let tmp = TempDir::new().expect("tempdir");
    let (base_url, requests) = spawn_auth_server("fresh-daemon-token").await;

    // Simulate MCP starting before daemon created store/.api_token.
    let gateway = HttpWhatsAppGateway::new(base_url, None).with_store_discovery(
        tmp.path().to_path_buf(),
        true,
        true,
    );

    // Daemon later starts and writes store/.api_token.
    std::fs::write(api_token_path(tmp.path()), "fresh-daemon-token").expect("write token");

    let res = gateway
        .send_text("15550001111@s.whatsapp.net", "hola", None, &[], 0)
        .await
        .expect("send should succeed after lazy token load");

    assert!(res.success);
    assert_eq!(res.message_id.as_deref(), Some("msg-1"));
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "lazy load should avoid an unnecessary 401 roundtrip"
    );
}

#[tokio::test]
async fn reloads_rotated_api_token_once_after_401() {
    let tmp = TempDir::new().expect("tempdir");
    let (base_url, requests) = spawn_auth_server("rotated-token-v2").await;

    // Gateway cached an older token from before a daemon token rotation.
    let gateway = HttpWhatsAppGateway::new(base_url, Some("stale-token-v1".to_string()))
        .with_store_discovery(tmp.path().to_path_buf(), true, true);

    std::fs::write(api_token_path(tmp.path()), "rotated-token-v2").expect("write rotated token");

    let groups = gateway
        .list_groups()
        .await
        .expect("should reload token on 401 and retry once");

    assert!(groups.is_empty());
    assert_eq!(
        requests.load(Ordering::SeqCst),
        2,
        "first request gets 401, retry succeeds with refreshed token"
    );

    // Subsequent requests should reuse the newly cached token directly.
    let _ = gateway.list_groups().await.expect("cached token reuse");
    assert_eq!(requests.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn does_not_loop_when_token_on_disk_is_unchanged_and_rejected() {
    let tmp = TempDir::new().expect("tempdir");
    let (base_url, requests) = spawn_auth_server("expected-secret").await;
    std::fs::write(api_token_path(tmp.path()), "wrong-secret").expect("write wrong token");

    let gateway = HttpWhatsAppGateway::new(base_url, Some("wrong-secret".to_string()))
        .with_store_discovery(tmp.path().to_path_buf(), true, true);

    let err = gateway
        .list_groups()
        .await
        .expect_err("unchanged invalid token must fail cleanly");

    assert!(err.to_string().contains("401"));
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn explicit_api_token_override_is_never_overwritten_from_disk() {
    let tmp = TempDir::new().expect("tempdir");
    let (base_url, requests) = spawn_auth_server("disk-token").await;
    std::fs::write(api_token_path(tmp.path()), "disk-token").expect("write disk token");

    let gateway = HttpWhatsAppGateway::new(base_url, Some("explicit-wrong".to_string()))
        .with_store_discovery(tmp.path().to_path_buf(), true, false);

    let err = gateway
        .list_groups()
        .await
        .expect_err("explicit --api-token override must be respected");

    assert!(err.to_string().contains("401"));
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn discovers_updated_api_url_from_store_dir() {
    let tmp = TempDir::new().expect("tempdir");
    let (live_url, requests) = spawn_auth_server("live-token").await;
    std::fs::write(api_token_path(tmp.path()), "live-token").expect("write token");

    // Simulate MCP starting with default/stale URL before daemon bound its actual port.
    let gateway = HttpWhatsAppGateway::new("http://127.0.0.1:1", None).with_store_discovery(
        tmp.path().to_path_buf(),
        true,
        true,
    );

    // Daemon later writes its active bound URL to store/.api_url.
    write_active_api_url(tmp.path(), &live_url).expect("write .api_url");

    let res = gateway
        .send_text("15550001111@s.whatsapp.net", "hola", None, &[], 0)
        .await
        .expect("should discover updated .api_url and .api_token");

    assert!(res.success);
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn explicit_api_url_override_is_never_overwritten_from_disk() {
    let tmp = TempDir::new().expect("tempdir");
    let (live_url, live_requests) = spawn_auth_server("live-token").await;
    write_active_api_url(tmp.path(), &live_url).expect("write .api_url");
    std::fs::write(api_token_path(tmp.path()), "live-token").expect("write token");

    // Pick a guaranteed-closed local port to act as the explicit --api-url override.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let closed_url = format!("http://{}", listener.local_addr().expect("addr"));
    drop(listener);

    let gateway = HttpWhatsAppGateway::new(closed_url, Some("live-token".to_string()))
        .with_store_discovery(tmp.path().to_path_buf(), false, true);

    let err = gateway
        .list_groups()
        .await
        .expect_err("explicit --api-url override must never be replaced by .api_url");

    assert!(err.to_string().contains("failed to reach daemon"));
    assert_eq!(live_requests.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn discovers_updated_api_url_and_reloads_rotated_token_together() {
    let tmp = TempDir::new().expect("tempdir");
    let (live_url, requests) = spawn_auth_server("rotated-token-v2").await;

    let gateway =
        HttpWhatsAppGateway::new("http://127.0.0.1:1", Some("stale-token-v1".to_string()))
            .with_store_discovery(tmp.path().to_path_buf(), true, true);

    write_active_api_url(tmp.path(), &live_url).expect("write .api_url");
    std::fs::write(api_token_path(tmp.path()), "rotated-token-v2").expect("write token");

    let groups = gateway
        .list_groups()
        .await
        .expect("should discover new URL, get 401 with stale token, reload token, and succeed");

    assert!(groups.is_empty());
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}
