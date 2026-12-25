//! HMAC-SHA256 signed outbound webhook dispatcher with strict SSRF protection.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use reqwest::Url;
use serde::Serialize;
use sha2::Sha256;
use tokio::sync::mpsc;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::domain::security::constant_time_eq;
use crate::error::{AppError, AppResult};

type HmacSha256 = Hmac<Sha256>;

const WEBHOOK_QUEUE_CAPACITY: usize = 256;
const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(10);
const WEBHOOK_BACKOFF_MS: &[u64] = &[200, 600, 1800];

/// Configuration for outbound WhatsApp event webhooks.
#[derive(Debug, Clone)]
pub struct WebhookConfig {
    pub url: String,
    pub secret: Option<String>,
    pub events: HashSet<String>,
    /// Opt-in: include message text body in `message` webhook payloads (default `false` for privacy).
    pub include_content: bool,
    /// Only enabled for local integration tests; production strictly blocks private/loopback IPs.
    pub allow_private_ips: bool,
}

impl WebhookConfig {
    pub fn new(
        url: String,
        secret: Option<String>,
        raw_events: Option<&str>,
        include_content: bool,
    ) -> AppResult<Self> {
        validate_webhook_url(&url, false)?;
        let events = parse_webhook_events(raw_events);
        Ok(Self {
            url,
            secret: secret.filter(|s| !s.trim().is_empty()),
            events,
            include_content,
            allow_private_ips: false,
        })
    }

    pub fn subscribes_to(&self, event_name: &str) -> bool {
        self.events.contains("*") || self.events.contains(event_name)
    }
}

fn parse_webhook_events(raw: Option<&str>) -> HashSet<String> {
    let mut set = HashSet::new();
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(csv) => {
            for item in csv.split(',') {
                let norm = item.trim().to_ascii_lowercase();
                if !norm.is_empty() {
                    set.insert(norm);
                }
            }
        }
        None => {
            set.insert("message".to_string());
            set.insert("connection".to_string());
        }
    }
    set
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        // CGNAT 100.64.0.0/10
        || (ip.octets()[0] == 100 && (ip.octets()[1] & 0b1100_0000) == 64)
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(v4);
    }
    let seg0 = ip.segments()[0];
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Unique Local Addresses fc00::/7
        || (seg0 & 0xfe00) == 0xfc00
        // Link-local fe80::/10
        || (seg0 & 0xffc0) == 0xfe80
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4),
        IpAddr::V6(v6) => is_blocked_ipv6(v6),
    }
}

/// Validates a webhook target URL against SSRF (blocks non-HTTPS remote URLs, localhost,
/// RFC1918 private networks, CGNAT, and cloud metadata endpoints `169.254.169.254`).
pub fn validate_webhook_url(raw_url: &str, allow_private_ips: bool) -> AppResult<Url> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(
            "webhook URL must not be empty".to_string(),
        ));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|e| AppError::Validation(format!("invalid webhook URL '{trimmed}': {e}")))?;

    let scheme = parsed.scheme();
    if !allow_private_ips && scheme != "https" {
        return Err(AppError::Validation(format!(
            "webhook URL must use https:// (got '{scheme}://')"
        )));
    }
    if scheme != "https" && scheme != "http" {
        return Err(AppError::Validation(format!(
            "unsupported webhook URL scheme '{scheme}'"
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::Validation(
            "webhook URL must not embed credentials".to_string(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::Validation("webhook URL must contain a host".to_string()))?;
    let host_lower = host.trim_matches(['[', ']']).to_ascii_lowercase();

    if !allow_private_ips {
        if host_lower == "localhost"
            || host_lower.ends_with(".localhost")
            || host_lower.ends_with(".local")
            || host_lower.ends_with(".internal")
            || host_lower == "metadata.google.internal"
        {
            return Err(AppError::Validation(format!(
                "SSRF guard blocked local/internal webhook host '{host}'"
            )));
        }
        if let Ok(ip) = host_lower.parse::<IpAddr>()
            && is_blocked_ip(ip)
        {
            return Err(AppError::Validation(format!(
                "SSRF guard blocked non-public IP address '{ip}'"
            )));
        }
    }

    Ok(parsed)
}

/// Computes `sha256=<64-hex>` HMAC-SHA256 over `"{timestamp}." || body`.
pub fn sign_webhook_payload(secret: &str, timestamp: i64, body: &[u8]) -> AppResult<String> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|e| AppError::Validation(format!("invalid webhook secret: {e}")))?;
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    let digest = mac.finalize().into_bytes();
    Ok(format!("sha256={}", hex_encode(&digest)))
}

/// Constant-time verification of `X-WA-Signature-256` against `secret`, `timestamp`, and raw `body`.
pub fn verify_webhook_signature(
    secret: &str,
    timestamp: i64,
    body: &[u8],
    supplied_header: &str,
) -> bool {
    match sign_webhook_payload(secret, timestamp, body) {
        Ok(expected) => constant_time_eq(&expected, supplied_header.trim()),
        Err(_) => false,
    }
}

/// Replay-resistant constant-time verification of `X-WA-Signature-256` enforcing `|now_unix - timestamp| <= max_skew_secs`.
pub fn verify_webhook_signature_with_tolerance(
    secret: &str,
    timestamp: i64,
    now_unix: i64,
    max_skew_secs: i64,
    body: &[u8],
    supplied_header: &str,
) -> bool {
    let Ok(max_skew) = u64::try_from(max_skew_secs) else {
        return false;
    };
    if now_unix.abs_diff(timestamp) > max_skew {
        return false;
    }
    verify_webhook_signature(secret, timestamp, body, supplied_header)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Envelope delivered as JSON body to the configured webhook endpoint.
#[derive(Debug, Clone, Serialize)]
pub struct WebhookEnvelope {
    pub delivery_id: String,
    pub event: String,
    pub timestamp: i64,
    pub data: serde_json::Value,
}

/// Non-blocking, bounded background dispatcher for signed outbound webhooks.
#[derive(Clone)]
pub struct WebhookDispatcher {
    config: WebhookConfig,
    tx: mpsc::Sender<WebhookEnvelope>,
}

impl WebhookDispatcher {
    /// Validates `config` and spawns a single background delivery task.
    pub fn spawn(config: WebhookConfig) -> AppResult<Self> {
        let parsed_url = validate_webhook_url(&config.url, config.allow_private_ips)?;
        let client = reqwest::Client::builder()
            .timeout(WEBHOOK_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(format!("whatsapp-mcp-rs/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| AppError::Gateway(format!("failed building webhook client: {e}")))?;

        let (tx, mut rx) = mpsc::channel::<WebhookEnvelope>(WEBHOOK_QUEUE_CAPACITY);
        let worker_cfg = config.clone();

        tokio::spawn(async move {
            while let Some(envelope) = rx.recv().await {
                deliver_with_retries(&client, &parsed_url, &worker_cfg, &envelope).await;
            }
        });

        Ok(Self { config, tx })
    }

    pub fn include_content(&self) -> bool {
        self.config.include_content
    }

    /// Enqueues an event without blocking the caller; drops safely if the bounded queue is saturated.
    pub fn emit(&self, event: &str, data: serde_json::Value) {
        if !self.config.subscribes_to(event) {
            return;
        }
        let envelope = WebhookEnvelope {
            delivery_id: Uuid::new_v4().to_string(),
            event: event.to_string(),
            timestamp: Utc::now().timestamp(),
            data,
        };
        if let Err(err) = self.tx.try_send(envelope) {
            warn!(event = %event, "dropping outbound webhook event (queue full or closed): {err}");
        }
    }
}

async fn deliver_with_retries(
    client: &reqwest::Client,
    url: &Url,
    config: &WebhookConfig,
    envelope: &WebhookEnvelope,
) {
    // Re-resolve DNS just before sending, validate EVERY resolved address, and pin reqwest
    // to the verified SocketAddr so a TTL-0 DNS rebinding attack cannot bypass the SSRF guard.
    let pinned_client = if !config.allow_private_ips
        && let Some(host) = url.host_str()
    {
        let port = url.port_or_known_default().unwrap_or(443);
        let mut chosen_addr: Option<std::net::SocketAddr> = None;
        match tokio::net::lookup_host((host, port)).await {
            Ok(addrs) => {
                for addr in addrs {
                    if is_blocked_ip(addr.ip()) {
                        warn!(
                            host = %host,
                            resolved_ip = %addr.ip(),
                            "SSRF guard blocked webhook delivery to private resolved IP"
                        );
                        return;
                    }
                    if chosen_addr.is_none() {
                        chosen_addr = Some(addr);
                    }
                }
            }
            Err(err) => {
                warn!(host = %host, "webhook DNS lookup failed: {err}");
                return;
            }
        }
        let Some(validated_addr) = chosen_addr else {
            warn!(host = %host, "webhook DNS lookup returned no addresses");
            return;
        };
        if host.trim_matches(['[', ']']).parse::<IpAddr>().is_err() {
            match reqwest::Client::builder()
                .timeout(WEBHOOK_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .user_agent(format!("whatsapp-mcp-rs/{}", env!("CARGO_PKG_VERSION")))
                .resolve(host, validated_addr)
                .build()
            {
                Ok(c) => Some(c),
                Err(err) => {
                    warn!(host = %host, "failed building DNS-pinned webhook client: {err}");
                    return;
                }
            }
        } else {
            None
        }
    } else {
        None
    };
    let active_client = pinned_client.as_ref().unwrap_or(client);

    let body = match serde_json::to_vec(envelope) {
        Ok(b) => b,
        Err(err) => {
            warn!("failed serializing webhook envelope: {err}");
            return;
        }
    };

    let sig = match config.secret.as_deref() {
        Some(secret) => sign_webhook_payload(secret, envelope.timestamp, &body).ok(),
        None => None,
    };

    for (attempt, backoff_ms) in WEBHOOK_BACKOFF_MS.iter().enumerate() {
        let mut req = active_client
            .post(url.clone())
            .header("Content-Type", "application/json")
            .header("X-WA-Event", &envelope.event)
            .header("X-WA-Delivery-Id", &envelope.delivery_id)
            .header("X-WA-Timestamp", envelope.timestamp.to_string())
            .body(body.clone());

        if let Some(ref signature) = sig {
            req = req.header("X-WA-Signature-256", signature);
        }

        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                debug!(
                    event = %envelope.event,
                    delivery_id = %envelope.delivery_id,
                    status = %resp.status(),
                    "delivered outbound webhook"
                );
                return;
            }
            Ok(resp) => {
                warn!(
                    attempt = attempt + 1,
                    status = %resp.status(),
                    event = %envelope.event,
                    "webhook endpoint returned non-2xx status"
                );
            }
            Err(err) => {
                warn!(
                    attempt = attempt + 1,
                    event = %envelope.event,
                    "webhook delivery error: {err}"
                );
            }
        }

        tokio::time::sleep(Duration::from_millis(*backoff_ms)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use std::sync::{Arc, Mutex};

    #[test]
    fn ssrf_guard_blocks_private_loopback_metadata_and_plain_http() {
        assert!(validate_webhook_url("https://hooks.example.com/wa", false).is_ok());
        assert!(validate_webhook_url("http://hooks.example.com/wa", false).is_err());
        assert!(validate_webhook_url("https://localhost/wa", false).is_err());
        assert!(validate_webhook_url("https://127.0.0.1/wa", false).is_err());
        assert!(validate_webhook_url("https://169.254.169.254/latest/meta-data", false).is_err());
        assert!(validate_webhook_url("https://10.0.0.5/wa", false).is_err());
        assert!(validate_webhook_url("https://192.168.1.1/wa", false).is_err());
        assert!(validate_webhook_url("https://172.16.0.10/wa", false).is_err());
        assert!(validate_webhook_url("https://[::1]/wa", false).is_err());
        assert!(validate_webhook_url("https://user:pass@hooks.example.com/wa", false).is_err());
    }

    #[test]
    fn hmac_signature_signs_verifies_and_rejects_tampering() {
        let body = br#"{"event":"message"}"#;
        let ts = 1_765_000_000i64;
        let sig = sign_webhook_payload("super-secret", ts, body).unwrap();
        assert!(sig.starts_with("sha256="));
        assert_eq!(sig.len(), 7 + 64);
        assert!(verify_webhook_signature("super-secret", ts, body, &sig));
        assert!(!verify_webhook_signature("wrong-secret", ts, body, &sig));
        assert!(!verify_webhook_signature(
            "super-secret",
            ts + 1,
            body,
            &sig
        ));
        assert!(!verify_webhook_signature("super-secret", ts, b"{}", &sig));
    }

    #[test]
    fn tolerance_verification_enforces_skew_and_resists_i64_extremes() {
        let body = br#"{"event":"call"}"#;
        let now = 1_765_000_000i64;
        let sig_now = sign_webhook_payload("super-secret", now, body).unwrap();
        assert!(verify_webhook_signature_with_tolerance(
            "super-secret",
            now,
            now + 300,
            300,
            body,
            &sig_now
        ));
        assert!(!verify_webhook_signature_with_tolerance(
            "super-secret",
            now,
            now + 301,
            300,
            body,
            &sig_now
        ));
        assert!(!verify_webhook_signature_with_tolerance(
            "super-secret",
            now,
            now,
            -1,
            body,
            &sig_now
        ));

        let sig_min = sign_webhook_payload("super-secret", i64::MIN, body).unwrap();
        assert!(!verify_webhook_signature_with_tolerance(
            "super-secret",
            i64::MIN,
            0,
            300,
            body,
            &sig_min
        ));
        assert!(!verify_webhook_signature_with_tolerance(
            "super-secret",
            i64::MIN,
            i64::MAX,
            300,
            body,
            &sig_min
        ));

        let wrap_target = now.wrapping_sub(i64::MIN);
        let sig_wrap = sign_webhook_payload("super-secret", wrap_target, body).unwrap();
        assert!(!verify_webhook_signature_with_tolerance(
            "super-secret",
            wrap_target,
            now,
            300,
            body,
            &sig_wrap
        ));
    }

    #[tokio::test]
    async fn dispatcher_delivers_signed_webhook_to_local_mock_server() {
        type CapturedDelivery = (String, String, String, Vec<u8>);
        let received: Arc<Mutex<Vec<CapturedDelivery>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = received.clone();

        let app = Router::new().route(
            "/hook",
            post(move |headers: HeaderMap, body: Bytes| {
                let rec = rec_clone.clone();
                async move {
                    let ev = headers
                        .get("x-wa-event")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let ts = headers
                        .get("x-wa-timestamp")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let sig = headers
                        .get("x-wa-signature-256")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    rec.lock().unwrap().push((ev, ts, sig, body.to_vec()));
                    StatusCode::OK
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let cfg = WebhookConfig {
            url: format!("http://{addr}/hook"),
            secret: Some("test-hmac-secret".to_string()),
            events: ["message".to_string()].into_iter().collect(),
            include_content: false,
            allow_private_ips: true,
        };
        let dispatcher = WebhookDispatcher::spawn(cfg).unwrap();
        dispatcher.emit(
            "message",
            serde_json::json!({ "chat_jid": "56911112222@s.whatsapp.net", "id": "M-1" }),
        );
        // Ignored event must not be delivered
        dispatcher.emit("connection", serde_json::json!({ "connected": true }));

        for _ in 0..30 {
            if !received.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let items = received.lock().unwrap().clone();
        assert_eq!(items.len(), 1);
        let (ev, ts_str, sig, body) = &items[0];
        assert_eq!(ev, "message");
        let ts: i64 = ts_str.parse().unwrap();
        assert!(verify_webhook_signature("test-hmac-secret", ts, body, sig));
    }
}
