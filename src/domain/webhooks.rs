//! HMAC-SHA256 signed outbound webhook dispatcher with strict SSRF protection.

use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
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
#[derive(Clone)]
pub struct WebhookConfig {
    pub url: String,
    pub secret: Option<String>,
    pub events: HashSet<String>,
    /// Opt-in: include message text body in `message` webhook payloads (default `false` for privacy).
    pub include_content: bool,
    /// Only enabled for local integration tests; production strictly blocks private/loopback IPs.
    pub allow_private_ips: bool,
}

impl fmt::Debug for WebhookConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookConfig")
            .field("url", &self.url)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("events", &self.events)
            .field("include_content", &self.include_content)
            .field("allow_private_ips", &self.allow_private_ips)
            .finish()
    }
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
    let o = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || o[0] >= 240
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4() {
        return is_blocked_ipv4(v4);
    }
    let segs = ip.segments();
    if segs[0..6] == [0, 0, 0, 0, 0xffff, 0] {
        let v4 = Ipv4Addr::from((u32::from(segs[6]) << 16) | u32::from(segs[7]));
        if is_blocked_ipv4(v4) {
            return true;
        }
    }
    let is_nat64_well_known = segs[0] == 0x0064
        && segs[1] == 0xff9b
        && segs[2] == 0
        && segs[3] == 0
        && segs[4] == 0
        && segs[5] == 0;
    let is_nat64_local = segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001;
    if is_nat64_well_known || is_nat64_local {
        let embedded = Ipv4Addr::from((u32::from(segs[6]) << 16) | u32::from(segs[7]));
        return is_nat64_local || is_blocked_ipv4(embedded);
    }
    if segs[0] == 0x2002 {
        let embedded = Ipv4Addr::from((u32::from(segs[1]) << 16) | u32::from(segs[2]));
        return is_blocked_ipv4(embedded);
    }
    let is_teredo = segs[0] == 0x2001 && segs[1] == 0x0000;
    let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8;
    let is_doc_9637 = segs[0] == 0x3fff && (segs[1] & 0xf000) == 0;
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_teredo
        || is_doc
        || is_doc_9637
        || (segs[0] & 0xfe00) == 0xfc00
        || (segs[0] & 0xffc0) == 0xfe80
        || (segs[0] & 0xffc0) == 0xfec0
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
    let host_lower = host
        .trim_matches(['[', ']'])
        .trim_end_matches('.')
        .to_ascii_lowercase();

    if !allow_private_ips {
        if host_lower.is_empty()
            || host_lower == "localhost"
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
    if secret.trim().is_empty() {
        return Err(AppError::Validation(
            "webhook secret must not be empty".to_string(),
        ));
    }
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

struct SsrfSafeResolver;

impl Resolve for SsrfSafeResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().trim_end_matches('.').to_string();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("webhook DNS lookup returned no addresses for '{host}'"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            for addr in &addrs {
                if is_blocked_ip(addr.ip()) {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!("SSRF guard blocked resolved IP '{}'", addr.ip()),
                    ))
                        as Box<dyn std::error::Error + Send + Sync>);
                }
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

impl WebhookDispatcher {
    /// Validates `config` and spawns a single background delivery task.
    pub fn spawn(config: WebhookConfig) -> AppResult<Self> {
        if config
            .secret
            .as_deref()
            .is_some_and(|s| s.trim().is_empty())
        {
            return Err(AppError::Validation(
                "webhook secret must not be empty".to_string(),
            ));
        }
        let parsed_url = validate_webhook_url(&config.url, config.allow_private_ips)?;
        let mut builder = reqwest::Client::builder()
            .timeout(WEBHOOK_TIMEOUT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(format!("whatsapp-mcp-rs/{}", env!("CARGO_PKG_VERSION")));
        if !config.allow_private_ips {
            builder = builder.dns_resolver(Arc::new(SsrfSafeResolver));
        }
        let client = builder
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
        let mut req = client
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
                let sanitized = err.without_url();
                warn!(
                    attempt = attempt + 1,
                    event = %envelope.event,
                    "webhook delivery error: {sanitized}"
                );
            }
        }

        if attempt + 1 < WEBHOOK_BACKOFF_MS.len() {
            tokio::time::sleep(Duration::from_millis(*backoff_ms)).await;
        }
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
        let secret = uuid::Uuid::new_v4().to_string();
        let wrong_secret = uuid::Uuid::new_v4().to_string();
        let sig = sign_webhook_payload(&secret, ts, body).unwrap();
        assert!(sig.starts_with("sha256="));
        assert_eq!(sig.len(), 7 + 64);
        assert!(verify_webhook_signature(&secret, ts, body, &sig));
        assert!(!verify_webhook_signature(&wrong_secret, ts, body, &sig));
        assert!(!verify_webhook_signature(&secret, ts + 1, body, &sig));
        assert!(!verify_webhook_signature(&secret, ts, b"{}", &sig));
    }

    #[test]
    fn tolerance_verification_enforces_skew_and_resists_i64_extremes() {
        let body = br#"{"event":"call"}"#;
        let now = 1_765_000_000i64;
        let secret = uuid::Uuid::new_v4().to_string();
        let sig_now = sign_webhook_payload(&secret, now, body).unwrap();
        assert!(verify_webhook_signature_with_tolerance(
            &secret,
            now,
            now + 300,
            300,
            body,
            &sig_now
        ));
        assert!(!verify_webhook_signature_with_tolerance(
            &secret,
            now,
            now + 301,
            300,
            body,
            &sig_now
        ));
        assert!(!verify_webhook_signature_with_tolerance(
            &secret, now, now, -1, body, &sig_now
        ));

        let sig_min = sign_webhook_payload(&secret, i64::MIN, body).unwrap();
        assert!(!verify_webhook_signature_with_tolerance(
            &secret,
            i64::MIN,
            0,
            300,
            body,
            &sig_min
        ));
        assert!(!verify_webhook_signature_with_tolerance(
            &secret,
            i64::MIN,
            i64::MAX,
            300,
            body,
            &sig_min
        ));

        let wrap_target = now.wrapping_sub(i64::MIN);
        let sig_wrap = sign_webhook_payload(&secret, wrap_target, body).unwrap();
        assert!(!verify_webhook_signature_with_tolerance(
            &secret,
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
