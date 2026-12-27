//! Persistent WhatsApp daemon command, socket binding, and graceful shutdown.

use std::sync::Arc;

use anyhow::Context;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info, warn};

use super::args::DaemonCliArgs;
use super::{SecurityBuildInput, build_security_policy, resolve_read_only_api_token};
use whatsapp_mcp_rs::adapters::whatsapp_native::NativeWhatsAppAdapter;
use whatsapp_mcp_rs::config::{AppConfig, QrMode, ToolsetsFilter};
use whatsapp_mcp_rs::daemon::http_api::build_router_full_with_chat_lock;
use whatsapp_mcp_rs::daemon::scheduler::spawn_scheduled_outbox_worker_with_audit;
use whatsapp_mcp_rs::domain::browser::BrowserChoice;
use whatsapp_mcp_rs::domain::pairing::PairingHub;
use whatsapp_mcp_rs::domain::protocol::{detect_system_hostname, resolve_device_name};
use whatsapp_mcp_rs::domain::security::{
    AllowedHostsPolicy, SecurityPolicy, SessionFileLock, load_or_create_api_token,
    remove_active_api_url_if_matches, validate_bind_security_full, write_active_api_url,
};
use whatsapp_mcp_rs::domain::telemetry::AuditLogger;
use whatsapp_mcp_rs::domain::webhooks::{WebhookConfig, WebhookDispatcher};
use whatsapp_mcp_rs::storage::sqlite::SqliteMessageStore;

pub async fn run_daemon(args: DaemonCliArgs) -> anyhow::Result<()> {
    let qr_mode = QrMode::parse(&args.qr_mode).context("invalid --qr-mode")?;
    let browser = BrowserChoice::parse(&args.browser).context("invalid --browser")?;
    if let Some(ref bin) = args.browser_bin
        && !bin.is_file()
    {
        anyhow::bail!(
            "invalid --browser-bin: binary not found at '{}'",
            bin.display()
        );
    }
    let toolsets = ToolsetsFilter::parse(&args.toolsets).context("invalid --toolsets")?;
    let read_only_api_token = resolve_read_only_api_token(
        args.read_only_api_token.clone(),
        std::env::var("WA_MCP_READ_ONLY_TOKEN").ok(),
    );
    let token = load_or_create_api_token(&args.store_dir, args.api_token.as_deref())
        .context("failed provisioning daemon API token")?;
    validate_bind_security_full(
        &args.api_bind,
        Some(&token),
        read_only_api_token.as_deref(),
        args.allow_remote,
    )
    .context("bind security check failed")?;
    let security = build_daemon_security(&args, read_only_api_token.as_deref())?;
    let session_lock = SessionFileLock::acquire(&args.store_dir)
        .context("another whatsapp-mcp-rs daemon already owns this store directory")?;
    let listener = bind_with_fallback(&args.api_bind, args.strict_port).await?;
    let bound_addr = listener.local_addr()?.to_string();
    let config = build_daemon_config(
        &args,
        &bound_addr,
        &token,
        read_only_api_token,
        qr_mode,
        browser,
        security.scrub_inbound,
    );
    if let Err(err) = write_active_api_url(&args.store_dir, &config.api_url) {
        warn!("failed writing .api_url discovery file: {err}");
    }
    serve_daemon_runtime(
        args,
        config,
        listener,
        session_lock,
        token,
        security,
        toolsets,
    )
    .await
}

fn build_daemon_security(
    args: &DaemonCliArgs,
    read_only_api_token: Option<&str>,
) -> anyhow::Result<SecurityPolicy> {
    let allowed_hosts =
        AllowedHostsPolicy::from_csv_and_bind(args.allowed_hosts.as_deref(), Some(&args.api_bind));
    build_security_policy(SecurityBuildInput {
        read_only: args.read_only,
        allow_recipients: args.allow_recipients.as_deref(),
        allow_chats: args.allow_chats.as_deref(),
        send_dirs: args.send_dirs.as_deref(),
        store_dir: &args.store_dir,
        confirm_send: args.confirm_send,
        scrub_inbound: !args.no_scrub,
        untrusted_fence: &args.untrusted_fence,
        allowed_hosts,
        max_sends_per_minute: (args.max_sends_per_minute > 0).then_some(args.max_sends_per_minute),
        max_sends_per_day: (args.max_sends_per_day > 0).then_some(args.max_sends_per_day),
        kill_switch: args.kill_switch,
        send_jitter_ms: (args.send_jitter_ms > 0).then_some(args.send_jitter_ms),
        max_media_mb: (args.max_media_mb > 0).then_some(args.max_media_mb),
        read_only_api_token,
        dedup_window_secs: (args.dedup_window_secs > 0).then_some(args.dedup_window_secs),
    })
}

fn build_daemon_config(
    args: &DaemonCliArgs,
    bound_addr: &str,
    token: &str,
    read_only_api_token: Option<String>,
    qr_mode: QrMode,
    browser: BrowserChoice,
    scrub_inbound: bool,
) -> AppConfig {
    let resolved_device_name = resolve_device_name(
        args.device_name.as_deref(),
        args.device_tag.as_deref(),
        detect_system_hostname().as_deref(),
    );
    let mut config = AppConfig {
        store_dir: args.store_dir.clone(),
        api_bind: bound_addr.to_string(),
        api_url: format!("http://{bound_addr}"),
        strict_port: args.strict_port,
        api_token: Some(token.to_string()),
        read_only_api_token,
        wa_version: args.wa_version.clone(),
        pair_phone: args.pair_phone.clone(),
        device_name: resolved_device_name,
        device_platform: args.device_platform.clone(),
        qr_mode,
        browser,
        browser_bin: args.browser_bin.clone(),
        read_only: args.read_only,
        allow_recipients: args.allow_recipients.clone(),
        allow_chats: args.allow_chats.clone(),
        send_dirs: args.send_dirs.clone(),
        confirm_send: args.confirm_send,
        scrub_inbound,
        max_sends_per_minute: (args.max_sends_per_minute > 0).then_some(args.max_sends_per_minute),
        max_sends_per_day: (args.max_sends_per_day > 0).then_some(args.max_sends_per_day),
        kill_switch: args.kill_switch,
        send_jitter_ms: (args.send_jitter_ms > 0).then_some(args.send_jitter_ms),
        max_media_mb: (args.max_media_mb > 0).then_some(args.max_media_mb),
        media_retention_days: args.media_retention_days,
        auto_reject_calls: args.auto_reject_calls,
        dedup_window_secs: (args.dedup_window_secs > 0).then_some(args.dedup_window_secs),
        stealth_presence: !args.online_presence,
        auto_relink_on_logout: if args.auto_relink_on_logout {
            Some(true)
        } else if args.no_auto_relink {
            Some(false)
        } else {
            None
        },
        toolsets: args.toolsets.clone(),
        enable_http_mcp: args.enable_http_mcp,
    };
    config.api_url = config.local_browser_base_url();
    config
}

fn init_audit_logger(store_dir: &std::path::Path) -> Option<Arc<AuditLogger>> {
    match AuditLogger::new(store_dir) {
        Ok(logger) => {
            if let Ok(pruned) = logger.prune_old_entries(30, false)
                && pruned > 0
            {
                info!(pruned, "pruned old audit log entries");
            }
            Some(Arc::new(logger))
        }
        Err(err) => {
            warn!("failed initializing audit logger: {err}");
            None
        }
    }
}

fn attach_optional_webhook(
    args: &DaemonCliArgs,
    adapter: &NativeWhatsAppAdapter,
) -> anyhow::Result<()> {
    if let Some(ref wh_url) = args.webhook_url {
        let wh_cfg = WebhookConfig::new(
            wh_url.clone(),
            args.webhook_secret.clone(),
            args.webhook_events.as_deref(),
            args.webhook_include_content,
        )
        .context("invalid webhook configuration")?;
        let dispatcher =
            WebhookDispatcher::spawn(wh_cfg).context("failed starting webhook dispatcher")?;
        adapter.attach_webhook_dispatcher(dispatcher);
        info!(
            webhook_url = %wh_url,
            include_content = args.webhook_include_content,
            "signed outbound webhook dispatcher enabled"
        );
    }
    Ok(())
}

async fn serve_daemon_runtime(
    args: DaemonCliArgs,
    config: AppConfig,
    listener: TcpListener,
    session_lock: SessionFileLock,
    token: String,
    security: SecurityPolicy,
    toolsets: ToolsetsFilter,
) -> anyhow::Result<()> {
    let bound_addr = config.api_bind.clone();
    let actual_url = config.api_url.clone();
    let store = SqliteMessageStore::open(&config.messages_db_path())
        .context("failed opening SQLite message store")?;
    let audit = init_audit_logger(&args.store_dir);
    let pairing = Arc::new(PairingHub::new());
    let adapter = Arc::new(
        NativeWhatsAppAdapter::new(config.clone(), store.clone(), pairing.clone())
            .context("failed initializing native WhatsApp adapter")?,
    );
    adapter.attach_security_policy(security.clone());
    attach_optional_webhook(&args, &adapter)?;

    let scheduler_store = store.clone();
    let scheduler_security = security.clone();
    let scheduler_audit = audit.clone();
    let router = build_router_full_with_chat_lock(
        adapter.clone(),
        pairing,
        adapter.chat_lock(),
        Some(token),
        security,
        Some(store),
        audit,
        toolsets,
        args.store_dir.clone(),
        args.enable_http_mcp,
    );
    info!(
        bind = %bound_addr,
        api_url = %actual_url,
        device_name = %config.device_name,
        read_only = args.read_only,
        http_mcp = args.enable_http_mcp,
        "HTTP control API listening (bearer auth enabled)"
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    adapter.attach_shutdown_tx(shutdown_tx.clone());
    let (scheduler_handle, supervisor_handle) = spawn_background_services(
        adapter,
        session_lock,
        scheduler_store,
        scheduler_security,
        scheduler_audit,
        &shutdown_tx,
        shutdown_rx,
    );
    await_daemon_shutdown(
        listener,
        router,
        shutdown_tx,
        scheduler_handle,
        supervisor_handle,
        &args.store_dir,
        &actual_url,
    )
    .await
}

fn spawn_background_services(
    adapter: Arc<NativeWhatsAppAdapter>,
    session_lock: SessionFileLock,
    scheduler_store: SqliteMessageStore,
    scheduler_security: SecurityPolicy,
    scheduler_audit: Option<Arc<AuditLogger>>,
    shutdown_tx: &watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
) -> (tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>) {
    let scheduler_handle = spawn_scheduled_outbox_worker_with_audit(
        scheduler_store,
        adapter.clone(),
        scheduler_security,
        adapter.chat_lock(),
        scheduler_audit,
        std::time::Duration::from_secs(2),
        shutdown_tx.subscribe(),
    );

    let disable_update_check = std::env::var("WA_NO_UPDATE_CHECK")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    if !disable_update_check {
        adapter.updater().spawn_background_watcher(
            std::time::Duration::from_secs(6 * 3600),
            shutdown_tx.subscribe(),
        );
    }

    let supervisor_adapter = adapter;
    let supervisor_handle = tokio::spawn(async move {
        if let Err(err) = supervisor_adapter
            .run_supervisor_with_lock(shutdown_rx, session_lock)
            .await
        {
            error!("whatsapp supervisor exited with error: {err}");
        }
    });
    (scheduler_handle, supervisor_handle)
}

async fn await_daemon_shutdown(
    listener: TcpListener,
    router: axum::Router,
    shutdown_tx: watch::Sender<bool>,
    scheduler_handle: tokio::task::JoinHandle<()>,
    supervisor_handle: tokio::task::JoinHandle<()>,
    store_dir: &std::path::Path,
    actual_url: &str,
) -> anyhow::Result<()> {
    let mut http_shutdown_rx = shutdown_tx.subscribe();
    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
        while !*http_shutdown_rx.borrow() {
            if http_shutdown_rx.changed().await.is_err() {
                break;
            }
        }
    });

    let ctrl_c_tx = shutdown_tx.clone();
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        info!("shutdown signal received, stopping daemon...");
        if ctrl_c_tx.send(true).is_err() {
            tracing::debug!("shutdown receivers already closed before signal dispatch");
        }
    });

    let serve_result = server.await;
    if shutdown_tx.send(true).is_err() {
        tracing::debug!("shutdown receivers already closed after HTTP server exit");
    }
    if let Err(err) = scheduler_handle.await {
        warn!("scheduled outbox worker join failed: {err}");
    }
    if let Err(err) = supervisor_handle.await {
        warn!("whatsapp supervisor join failed: {err}");
    }
    remove_active_api_url_if_matches(store_dir, actual_url);
    serve_result.context("HTTP control server failed")?;
    Ok(())
}

async fn bind_with_fallback(requested: &str, strict_port: bool) -> anyhow::Result<TcpListener> {
    match TcpListener::bind(requested).await {
        Ok(listener) => Ok(listener),
        Err(err) if err.kind() == std::io::ErrorKind::AddrInUse && !strict_port => {
            let host = requested
                .rsplit_once(':')
                .map(|(h, _)| h)
                .filter(|h| !h.is_empty())
                .unwrap_or("127.0.0.1");
            let fallback_bind = format!("{host}:0");
            let listener = TcpListener::bind(&fallback_bind).await.with_context(|| {
                format!("port '{requested}' in use and fallback bind '{fallback_bind}' failed")
            })?;
            let actual = listener.local_addr()?;
            warn!(
                requested,
                fallback = %actual,
                "requested port already in use; bound free ephemeral port"
            );
            Ok(listener)
        }
        Err(err) => {
            Err(err).with_context(|| format!("failed binding HTTP control API to {requested}"))
        }
    }
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(err) => {
                error!("failed installing SIGTERM handler: {err}; falling back to SIGINT only");
                if let Err(ctrl_err) = tokio::signal::ctrl_c().await {
                    error!("failed waiting for SIGINT: {ctrl_err}");
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        if let Err(ctrl_err) = tokio::signal::ctrl_c().await {
            error!("failed waiting for SIGINT: {ctrl_err}");
        }
    }
}
