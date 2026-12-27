//! Connection lifecycle, pairing QR/code, logout, and stream status event handlers.

use std::io::IsTerminal;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tracing::{info, warn};
use whatsapp_rust::prelude::Client;
use whatsapp_rust::wacore::types::events::{self as wa_events, ConnectFailureReason};

use super::ProtocolEventContext;
use crate::adapters::whatsapp_native::{
    NEXT_QR_OPEN_DEFAULT, NEXT_QR_OPEN_FORCE, NEXT_QR_OPEN_SUPPRESS,
};
use crate::config::EffectiveQrMode;
use crate::domain::browser::open_browser_window;
use crate::domain::qr::{
    CLEAR_TERMINAL_AND_SCROLLBACK, format_connected_banner, render_compact_qr,
    style_ok_banner_for_tty, style_qr_for_tty,
};
use crate::domain::webhooks::WebhookDispatcher;
use crate::storage::sqlite::SqliteMessageStore;

fn clear_active_calls(ctx: &ProtocolEventContext) {
    match ctx.active_calls.write() {
        Ok(mut guard) => guard.clear(),
        Err(poisoned) => poisoned.into_inner().clear(),
    }
}

fn emit_connection_webhook(webhooks: Option<&WebhookDispatcher>, state: &str, detail: &str) {
    if let Some(wh) = webhooks {
        wh.emit(
            "connection",
            serde_json::json!({
                "state": state,
                "detail": detail,
            }),
        );
    }
}

pub(super) async fn handle_connected(
    conn: &wa_events::Connected,
    client: &Arc<Client>,
    ctx: &ProtocolEventContext,
) {
    let fallback = conn.app_version_fallback.is_some();
    if let Some(fb) = &conn.app_version_fallback {
        warn!(?fb.version, ?fb.reason, "connected using WA version fallback");
    } else {
        info!("connected to WhatsApp Web");
    }
    if ctx.stealth_presence
        && let Err(err) = client.presence().set_unavailable().await
    {
        warn!(%err, "failed sending stealth unavailable presence on connect");
    }
    let session_db_path = ctx.session_db_path.as_path();
    let current_jid = ctx
        .health
        .snapshot()
        .connected_jid
        .or_else(|| SqliteMessageStore::read_own_pn_from_session_db(session_db_path));
    let current_lid = ctx
        .health
        .snapshot()
        .connected_lid
        .or_else(|| SqliteMessageStore::read_own_lid_from_session_db(session_db_path));
    if let Err(err) = ctx.store.sync_lid_mappings_from_session_db(session_db_path) {
        warn!(%err, "failed syncing LID mappings on connect");
    }
    ctx.pairing.mark_connected(current_jid.clone());
    if ctx.qr_visible.swap(false, Ordering::SeqCst) {
        clear_qr_and_print_banner(current_jid.as_deref());
    }
    ctx.health.mark_connected(current_jid.clone(), fallback);
    ctx.health.set_connected_lid(current_lid);
    ctx.health
        .update_session_health(SqliteMessageStore::read_session_health_from_session_db(
            session_db_path,
        ));
    if let Some(ref wh) = ctx.webhooks {
        wh.emit(
            "connection",
            serde_json::json!({
                "state": "connected",
                "jid": current_jid,
                "fallback_version": fallback,
            }),
        );
    }
}

pub(super) fn handle_pair_success(pair: &wa_events::PairSuccess, ctx: &ProtocolEventContext) {
    let jid_str = pair.id.to_non_ad().to_string();
    let lid_str = pair.lid.to_non_ad().to_string();
    if lid_str.ends_with("@lid")
        && jid_str.ends_with("@s.whatsapp.net")
        && let Err(err) = ctx.store.upsert_lid_mapping(&lid_str, &jid_str)
    {
        warn!(%err, "failed storing LID mapping on pair success");
    }
    info!(jid = %jid_str, lid = %lid_str, "device pairing succeeded");
    ctx.pairing.mark_connected(Some(jid_str.clone()));
    if ctx.qr_visible.swap(false, Ordering::SeqCst) {
        clear_qr_and_print_banner(Some(&jid_str));
    }
    ctx.health.mark_connected(Some(jid_str), false);
    if lid_str.ends_with("@lid") {
        ctx.health.set_connected_lid(Some(lid_str));
    }
}

pub(in crate::adapters::whatsapp_native) fn handle_pairing_qr_code(
    qr: &wa_events::PairingQrCode,
    ctx: &ProtocolEventContext,
) {
    if ctx.relink_pending.load(Ordering::Acquire) {
        info!("ignoring stale pairing QR while session relink is pending");
        return;
    }
    ctx.health.mark_awaiting_qr();
    ctx.qr_visible.store(true, Ordering::SeqCst);
    let timeout_secs = qr.timeout.as_secs();
    let effective = ctx.qr_mode.resolve();
    let published = match ctx.pairing.publish_qr(&qr.code, timeout_secs) {
        Ok(pair) => Some(pair),
        Err(err) => {
            warn!("failed preparing SVG pairing QR: {err}");
            None
        }
    };
    if let Some((token, is_first)) = published
        && is_first
    {
        let override_mode = ctx
            .next_qr_open_browser
            .swap(NEXT_QR_OPEN_DEFAULT, Ordering::AcqRel);
        let should_open = match override_mode {
            NEXT_QR_OPEN_FORCE => true,
            NEXT_QR_OPEN_SUPPRESS => false,
            _ => effective == EffectiveQrMode::Web,
        };
        if should_open {
            open_web_qr_window(&token, ctx);
        }
    }
    match effective {
        EffectiveQrMode::Web => {}
        EffectiveQrMode::Terminal => present_terminal_qr(&qr.code, timeout_secs),
        EffectiveQrMode::None => info!(timeout_secs, "pairing QR received (--qr-mode none)"),
    }
}

fn open_web_qr_window(token: &str, ctx: &ProtocolEventContext) {
    let url = format!(
        "{}/qr?token={token}",
        ctx.browser_base_url.trim_end_matches('/')
    );
    eprintln!(
        "Abre esta ventana de vinculación (enlace de un solo uso y socket exclusivo):\n  {url}"
    );
    match open_browser_window(&url, 380, 520, ctx.browser, ctx.browser_bin.as_deref()) {
        Ok(launched) => info!(browser = %launched, "opened pairing QR window"),
        Err(err) => {
            warn!("no se pudo abrir navegador automáticamente ({err}); abre la URL manualmente")
        }
    }
}

fn present_terminal_qr(code: &str, timeout_secs: u64) {
    let is_tty = std::io::stderr().is_terminal();
    if is_tty {
        eprint!("{CLEAR_TERMINAL_AND_SCROLLBACK}");
    }
    eprintln!(
        "Escanea este QR en WhatsApp -> Dispositivos vinculados (expira en {timeout_secs}s):"
    );
    match render_compact_qr(code) {
        Ok(compact) => {
            if is_tty {
                eprintln!("{}", style_qr_for_tty(&compact));
            } else {
                eprintln!("{compact}");
            }
        }
        Err(err) => warn!("failed rendering compact QR: {err}; raw code: {code}"),
    }
}

pub(super) fn handle_pairing_qr_exhausted(ctx: &ProtocolEventContext) {
    ctx.pairing.mark_expired();
    if ctx.qr_visible.swap(false, Ordering::SeqCst) {
        if ctx.qr_mode.resolve() == EffectiveQrMode::Terminal && std::io::stderr().is_terminal() {
            eprint!("{CLEAR_TERMINAL_AND_SCROLLBACK}");
        }
        eprintln!("[INFO] Tiempo de QR agotado. Esperando reconexión o nuevo código...");
    }
}

pub(super) fn handle_pairing_code(code: &wa_events::PairingCode, ctx: &ProtocolEventContext) {
    ctx.health.mark_awaiting_pair_code(&code.code);
    eprintln!(
        "\n=== WhatsApp Pair Code: {} (expires in {}s) ===\n",
        code.code,
        code.timeout.as_secs()
    );
}

pub(super) fn handle_disconnected(disc: &wa_events::Disconnected, ctx: &ProtocolEventContext) {
    clear_active_calls(ctx);
    let detail = format!("{:?}", disc.reason);
    ctx.health.mark_reconnecting(detail.clone());
    emit_connection_webhook(ctx.webhooks.as_ref(), "disconnected", &detail);
}

pub(super) fn handle_client_outdated(ctx: &ProtocolEventContext) {
    clear_active_calls(ctx);
    let detail = "server rejected client version as outdated";
    ctx.health.mark_client_outdated(detail);
    emit_connection_webhook(ctx.webhooks.as_ref(), "client_outdated", detail);
}

pub(super) fn handle_logged_out(lo: &wa_events::LoggedOut, ctx: &ProtocolEventContext) {
    clear_active_calls(ctx);
    let detail = format!("reason={:?}, on_connect={}", lo.reason, lo.on_connect);
    match lo.reason {
        ConnectFailureReason::TempBanned => {
            ctx.health.mark_temporary_ban(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "temporary_ban", &detail);
        }
        ConnectFailureReason::ClientOutdated => {
            ctx.health.mark_client_outdated(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "client_outdated", &detail);
        }
        ConnectFailureReason::AccountLocked => {
            ctx.health.mark_account_locked(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "logged_out", &detail);
        }
        _ => {
            ctx.presence.clear();
            ctx.health.mark_logged_out(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "logged_out", &detail);
        }
    }
}

pub(super) fn handle_temporary_ban(ban: &wa_events::TemporaryBan, ctx: &ProtocolEventContext) {
    clear_active_calls(ctx);
    let detail = format!("{}, expires in {}s", ban.code, ban.expire.as_secs());
    ctx.health.mark_temporary_ban(detail.clone());
    emit_connection_webhook(ctx.webhooks.as_ref(), "temporary_ban", &detail);
}

pub(super) fn handle_stream_replaced(ctx: &ProtocolEventContext) {
    clear_active_calls(ctx);
    let detail = "another client stream replaced this session";
    ctx.health.mark_error("stream_replaced", detail);
    emit_connection_webhook(ctx.webhooks.as_ref(), "stream_replaced", detail);
}

pub(super) fn handle_connect_failure(cf: &wa_events::ConnectFailure, ctx: &ProtocolEventContext) {
    let detail = format!("{:?}", cf.reason);
    match cf.reason {
        ConnectFailureReason::LoggedOut | ConnectFailureReason::UnknownLogout => {
            clear_active_calls(ctx);
            ctx.presence.clear();
            ctx.health.mark_logged_out(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "logged_out", &detail);
        }
        ConnectFailureReason::AccountLocked => {
            clear_active_calls(ctx);
            ctx.health.mark_account_locked(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "logged_out", &detail);
        }
        ConnectFailureReason::TempBanned => {
            clear_active_calls(ctx);
            ctx.health.mark_temporary_ban(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "temporary_ban", &detail);
        }
        ConnectFailureReason::ClientOutdated => {
            clear_active_calls(ctx);
            ctx.health.mark_client_outdated(detail.clone());
            emit_connection_webhook(ctx.webhooks.as_ref(), "client_outdated", &detail);
        }
        _ => {
            ctx.health
                .mark_reconnecting(format!("connect failure: {detail}"));
            emit_connection_webhook(ctx.webhooks.as_ref(), "connect_failure", &detail);
        }
    }
}

fn clear_qr_and_print_banner(jid: Option<&str>) {
    let banner = format_connected_banner(jid);
    if std::io::stderr().is_terminal() {
        eprint!("{CLEAR_TERMINAL_AND_SCROLLBACK}");
        eprintln!("{}", style_ok_banner_for_tty(&banner));
    } else {
        eprintln!("{banner}");
    }
}
