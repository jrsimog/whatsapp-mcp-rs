use std::sync::Arc;

use axum::extract::ws::{
    Message as WsMessage, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};

use super::ApiState;
use super::payloads::TokenQuery;
use crate::domain::pairing::{PairingHub, PairingTokenError, PairingUpdate, SocketLease};
use tracing::debug;

const PAIRING_HTML: &str = include_str!("../web/pairing.html");
const UNLOCK_PAGE_HTML: &str = include_str!("../web/unlock.html");

pub(super) enum UiLang {
    Es,
    En,
}

impl UiLang {
    fn code(self) -> &'static str {
        match self {
            Self::Es => "es",
            Self::En => "en",
        }
    }

    fn parse_tag(raw: &str) -> Option<Self> {
        let primary = raw
            .trim()
            .split([',', ';'])
            .next()
            .unwrap_or("")
            .trim()
            .split(['-', '_', '.'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match primary.as_str() {
            "es" => Some(Self::Es),
            "en" => Some(Self::En),
            _ => None,
        }
    }

    fn detect(
        explicit_param: Option<&str>,
        accept_language: Option<&str>,
        env_locale: Option<&str>,
    ) -> Self {
        if let Some(lang) = explicit_param.and_then(Self::parse_tag) {
            return lang;
        }
        if let Some(header) = accept_language {
            for part in header.split(',') {
                if let Some(lang) = Self::parse_tag(part) {
                    return lang;
                }
            }
        }
        if let Some(lang) = env_locale.and_then(Self::parse_tag) {
            return lang;
        }
        Self::En
    }

    pub(super) fn from_request(headers: &HeaderMap, explicit_param: Option<&str>) -> Self {
        let accept = headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|v| v.to_str().ok());
        let env_locale = std::env::var("LC_ALL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("LC_MESSAGES")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| std::env::var("LANG").ok().filter(|s| !s.trim().is_empty()));
        Self::detect(explicit_param, accept, env_locale.as_deref())
    }
}

const BRAND_LOGO_PNG: &[u8] = include_bytes!("../../../docs/assets/logo.png");

pub(super) async fn handle_brand_logo() -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    (headers, BRAND_LOGO_PNG).into_response()
}

pub(super) fn no_store_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self' ws: wss:; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    headers
}

pub(super) async fn handle_qr_page(
    State(state): State<ApiState>,
    req_headers: HeaderMap,
    Query(query): Query<TokenQuery>,
) -> Response {
    let headers = no_store_headers();
    let lang = UiLang::from_request(&req_headers, query.lang.as_deref());
    match state.pairing.validate_token(&query.token) {
        Ok(()) => (headers, Html(render_pairing_html(lang))).into_response(),
        Err(PairingTokenError::AlreadyCompleted) => (
            StatusCode::GONE,
            headers,
            Html(render_already_linked_html(lang)),
        )
            .into_response(),
        Err(PairingTokenError::InvalidToken | PairingTokenError::SocketAlreadyActive) => (
            StatusCode::FORBIDDEN,
            headers,
            Html(render_invalid_token_html(lang)),
        )
            .into_response(),
    }
}

pub(super) async fn handle_qr_ws(
    State(state): State<ApiState>,
    Query(query): Query<TokenQuery>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let lease = match state.pairing.try_acquire_socket(&query.token) {
        Ok(lease) => lease,
        Err(PairingTokenError::InvalidToken) => {
            return (StatusCode::FORBIDDEN, "invalid pairing token").into_response();
        }
        Err(PairingTokenError::AlreadyCompleted) => {
            return (StatusCode::GONE, "pairing already completed").into_response();
        }
        Err(PairingTokenError::SocketAlreadyActive) => {
            return (
                StatusCode::CONFLICT,
                "another pairing window already holds the exclusive socket",
            )
                .into_response();
        }
    };

    match ws {
        Ok(ws) => {
            let hub = state.pairing.clone();
            ws.on_upgrade(move |socket| serve_pairing_socket(socket, hub, lease))
        }
        Err(rejection) => rejection.into_response(),
    }
}

async fn serve_pairing_socket(mut socket: WebSocket, hub: Arc<PairingHub>, _lease: SocketLease) {
    let mut rx = hub.subscribe();
    let initial = rx.borrow_and_update().clone();
    if send_pairing_update(&mut socket, &initial).await.is_err() {
        return;
    }
    if matches!(initial, PairingUpdate::Connected { .. }) {
        if let Err(err) = socket.send(WsMessage::Close(None)).await {
            debug!("pairing websocket close send failed: {err}");
        }
        return;
    }

    loop {
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let update = rx.borrow_and_update().clone();
                let is_connected = matches!(update, PairingUpdate::Connected { .. });
                if send_pairing_update(&mut socket, &update).await.is_err() {
                    break;
                }
                if is_connected {
                    if let Err(err) = socket.send(WsMessage::Close(None)).await {
                        debug!("pairing websocket close send failed: {err}");
                    }
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        debug!("pairing websocket error: {err}");
                        break;
                    }
                }
            }
        }
    }
}

async fn send_pairing_update(socket: &mut WebSocket, update: &PairingUpdate) -> Result<(), ()> {
    let json = serde_json::to_string(update).map_err(|_| ())?;
    socket
        .send(WsMessage::Text(json.into()))
        .await
        .map_err(|_| ())
}

pub(super) async fn handle_qr_relink(
    State(state): State<ApiState>,
    Query(query): Query<TokenQuery>,
) -> Response {
    if state.security.read_only {
        return (StatusCode::FORBIDDEN, "daemon is running in read-only mode").into_response();
    }
    if let Err(err) = state.pairing.consume_relink_token(&query.token) {
        let status = match err {
            PairingTokenError::AlreadyCompleted => StatusCode::GONE,
            PairingTokenError::InvalidToken | PairingTokenError::SocketAlreadyActive => {
                StatusCode::FORBIDDEN
            }
        };
        return (status, "invalid or expired pairing token").into_response();
    }
    match state.gateway.trigger_relink(15, false).await {
        Ok(res) => (StatusCode::OK, axum::Json(res)).into_response(),
        Err(err) => super::ApiError::from(err).into_response(),
    }
}

pub(super) fn render_pairing_html(lang: UiLang) -> String {
    let (title, heading, subtitle, loading, connecting, relink_label) = match lang {
        UiLang::Es => (
            "WhatsApp MCP - Vincular dispositivo",
            "WhatsApp -> Dispositivos vinculados",
            "Escanea este QR compacto. Esta ventana se cierra automáticamente al conectar.",
            "Cargando QR...",
            "Conectando socket exclusivo...",
            "Re-vincular sesión",
        ),
        UiLang::En => (
            "WhatsApp MCP - Link device",
            "WhatsApp -> Linked Devices",
            "Scan this compact QR code. This window closes automatically once connected.",
            "Loading QR...",
            "Connecting exclusive socket...",
            "Relink Session",
        ),
    };
    PAIRING_HTML
        .replace("__LANG__", lang.code())
        .replace("__TITLE__", title)
        .replace("__HEADING__", heading)
        .replace("__SUBTITLE__", subtitle)
        .replace("__LOADING__", loading)
        .replace("__CONNECTING__", connecting)
        .replace("__RELINK_LABEL__", relink_label)
}

pub(super) fn render_status_card_html(
    lang: UiLang,
    is_ok: bool,
    title: &str,
    body_html: &str,
) -> String {
    let (accent, border, title_html) = if is_ok {
        (
            "#22c55e",
            "#22c55e",
            format!(
                "<div style=\"font-size:38px;font-weight:800;margin-bottom:6px;\">{title}</div>"
            ),
        )
    } else {
        (
            "#e2e8f0",
            "#334155",
            format!("<h2 style=\"font-size:16px;margin:0 0 8px;\">{title}</h2>"),
        )
    };
    format!(
        "<!DOCTYPE html>\n<html lang=\"{}\"><head><meta charset=\"utf-8\" /><link rel=\"icon\" type=\"image/png\" href=\"/assets/logo.png\" /></head><body style=\"font-family:system-ui;background:#0b1220;color:{accent};display:grid;place-items:center;min-height:100vh;margin:0;\"><div style=\"padding:24px;border:1px solid {border};border-radius:12px;max-width:320px;text-align:center;\"><img src=\"/assets/logo.png\" alt=\"whatsapp-mcp-rs logo\" style=\"width:68px;height:auto;display:block;margin:0 auto 12px;\" />{title_html}<p style=\"font-size:13px;color:#cbd5e1;margin:0;\">{body_html}</p></div></body></html>",
        lang.code()
    )
}

pub(super) fn render_invalid_token_html(lang: UiLang) -> String {
    match lang {
        UiLang::Es => render_status_card_html(
            lang,
            false,
            "Enlace inválido o expirado",
            "Vuelve a ejecutar <code>whatsapp-mcp-rs</code> para generar un enlace nuevo.",
        ),
        UiLang::En => render_status_card_html(
            lang,
            false,
            "Invalid or expired link",
            "Run <code>whatsapp-mcp-rs</code> again to generate a new pairing link.",
        ),
    }
}

pub(super) fn render_already_linked_html(lang: UiLang) -> String {
    match lang {
        UiLang::Es => render_status_card_html(
            lang,
            true,
            "OK",
            "WhatsApp ya está vinculado. Puedes cerrar esta ventana.",
        ),
        UiLang::En => render_status_card_html(
            lang,
            true,
            "OK",
            "WhatsApp is already linked. You can close this window.",
        ),
    }
}

pub(super) fn render_unlock_already_done_html(lang: UiLang) -> String {
    match lang {
        UiLang::Es => render_status_card_html(
            lang,
            true,
            "OK",
            "Los chats restringidos ya están desbloqueados temporalmente. Puedes cerrar esta ventana.",
        ),
        UiLang::En => render_status_card_html(
            lang,
            true,
            "OK",
            "Restricted chats are already temporarily unlocked. You can close this window.",
        ),
    }
}

pub(super) fn render_unlock_invalid_token_html(lang: UiLang) -> String {
    match lang {
        UiLang::Es => render_status_card_html(
            lang,
            false,
            "Enlace no válido",
            "Solicita abrir la ventana de clave o ejecuta <code>whatsapp-mcp-rs unlock</code>.",
        ),
        UiLang::En => render_status_card_html(
            lang,
            false,
            "Invalid link",
            "Request a new unlock prompt or run <code>whatsapp-mcp-rs unlock</code>.",
        ),
    }
}

pub(super) fn render_unlock_page_html(lang: UiLang, initial_ttl_secs: u64) -> String {
    let min_minutes = crate::domain::chat_lock::MIN_UNLOCK_TTL_SECS / 60;
    let max_minutes = crate::domain::chat_lock::MAX_UNLOCK_TTL_SECS / 60;
    let initial_minutes =
        (initial_ttl_secs.saturating_add(30) / 60).clamp(min_minutes, max_minutes);
    let (
        title,
        heading,
        subtitle,
        group_aria,
        code_label,
        show_aria,
        show_title,
        ttl_label,
        ttl_aria,
        custom_label,
        slider_aria,
        submit_label,
    ) = match lang {
        UiLang::Es => (
            "Desbloquear chats restringidos",
            "Chats restringidos",
            "Abrir esta ventana no implica que existan chats ocultos. Solo la clave real habilita acceso local.",
            "Desbloquear chats restringidos",
            "Código secreto",
            "Mostrar código secreto",
            "Mostrar código",
            "Tiempo visible",
            "Duración de visibilidad",
            "Personalizado",
            "Duración personalizada de 3 minutos a 24 horas",
            "Desbloquear",
        ),
        UiLang::En => (
            "Unlock restricted chats",
            "Restricted chats",
            "Opening this window does not imply hidden chats exist. Only the real code enables local access.",
            "Unlock restricted chats",
            "Secret code",
            "Show secret code",
            "Show code",
            "Visible duration",
            "Visibility duration",
            "Custom",
            "Custom duration from 3 minutes to 24 hours",
            "Unlock",
        ),
    };
    UNLOCK_PAGE_HTML
        .replace("__LANG__", lang.code())
        .replace("__TITLE__", title)
        .replace("__HEADING__", heading)
        .replace("__SUBTITLE__", subtitle)
        .replace("__GROUP_ARIA__", group_aria)
        .replace("__CODE_LABEL__", code_label)
        .replace("__SHOW_ARIA__", show_aria)
        .replace("__SHOW_TITLE__", show_title)
        .replace("__TTL_LABEL__", ttl_label)
        .replace("__TTL_ARIA__", ttl_aria)
        .replace("__CUSTOM_LABEL__", custom_label)
        .replace("__SLIDER_ARIA__", slider_aria)
        .replace("__SUBMIT_LABEL__", submit_label)
        .replace("__INITIAL_MINUTES__", &initial_minutes.to_string())
}
