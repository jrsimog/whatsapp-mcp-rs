//! Diagnostic, telemetry, browser-detection, and restricted-chat CLI subcommands.

use std::path::{Path, PathBuf};

use anyhow::Context;

use whatsapp_mcp_rs::adapters::http_gateway::HttpWhatsAppGateway;
use whatsapp_mcp_rs::config::DEFAULT_API_URL;
use whatsapp_mcp_rs::domain::browser::detect_installed_browsers;
use whatsapp_mcp_rs::domain::chat_lock::{CHAT_LOCK_META_KEY, StoredSecretCode};
use whatsapp_mcp_rs::domain::security::{
    api_token_path, api_url_path, load_existing_api_token, read_active_api_url, resolve_api_url,
};
use whatsapp_mcp_rs::domain::telemetry::UsageSummary;
use whatsapp_mcp_rs::ports::gateway::WhatsAppGateway;
use whatsapp_mcp_rs::storage::sqlite::SqliteMessageStore;

pub async fn run_health(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
) -> anyhow::Result<()> {
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading API token")?;
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);
    let health = gateway.health().await?;
    println!("{}", serde_json::to_string_pretty(&health)?);
    Ok(())
}

pub async fn run_stats(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
    window_hours: u64,
    as_json: bool,
) -> anyhow::Result<()> {
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading API token")?;
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);

    let summary: UsageSummary = match gateway.usage_stats(window_hours).await {
        Ok(live) => live,
        Err(err) => {
            let db_path = store_dir.join("messages.db");
            if !db_path.exists() {
                return Err(err.into());
            }
            let store = SqliteMessageStore::open(&db_path)?;
            store.usage_stats(window_hours, &store_dir)?
        }
    };

    if as_json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }

    print_stats_table(&summary);
    Ok(())
}

fn print_stats_table(s: &UsageSummary) {
    println!(
        "=== whatsapp-mcp-rs v{} — Consumo y Uso ({}h) ===",
        env!("CARGO_PKG_VERSION"),
        s.window_hours
    );
    println!(
        "Proceso PID {:?} | Threads: {:?} | CPU acumulada: {:?} ms",
        s.resources.pid, s.resources.threads, s.resources.cpu_time_ms
    );
    println!(
        "RAM privada real (Private_Dirty): {} KB | PSS: {} KB | RSS: {} KB | Swap: {} KB",
        s.resources.private_dirty_kb.unwrap_or(0),
        s.resources.pss_kb.unwrap_or(0),
        s.resources.rss_kb.unwrap_or(0),
        s.resources.swap_kb.unwrap_or(0),
    );
    println!(
        "Disco store: messages.db={:.2} MB, WAL={:.2} MB, session.db={:.2} MB, audit={:.1} KB, media={:.2} MB",
        s.resources.messages_db_bytes as f64 / 1_048_576.0,
        s.resources.messages_wal_bytes as f64 / 1_048_576.0,
        s.resources.session_db_bytes as f64 / 1_048_576.0,
        s.resources.audit_log_bytes as f64 / 1024.0,
        s.resources.media_dir_bytes as f64 / 1_048_576.0,
    );
    println!(
        "Indice SQLite: {} chats | {} mensajes | {} contactos | {} mapeos LID | {} reacciones",
        s.store.chats, s.store.messages, s.store.contacts, s.store.lid_mappings, s.store.reactions
    );
    println!(
        "Uso ventana ({}h): {} llamadas | {} errores | {} bytes (~{} tokens estimados)",
        s.window_hours, s.total_calls, s.total_errors, s.total_response_bytes, s.total_est_tokens
    );

    if s.by_tool.is_empty() {
        println!("(sin llamadas registradas en la ventana)");
        return;
    }

    println!(
        "\n{:<26} {:>6} {:>6} {:>8} {:>8} {:>8} {:>10} {:>9}",
        "Herramienta", "Calls", "Errs", "Avg(ms)", "p50(ms)", "p95(ms)", "Bytes", "~Tokens"
    );
    println!("{}", "-".repeat(87));
    for t in &s.by_tool {
        println!(
            "{:<26} {:>6} {:>6} {:>8.2} {:>8.2} {:>8.2} {:>10} {:>9}",
            t.tool, t.calls, t.errors, t.avg_ms, t.p50_ms, t.p95_ms, t.total_bytes, t.est_tokens
        );
    }
}

pub async fn run_doctor(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
) -> anyhow::Result<()> {
    let mut warnings = 0u32;
    let mut failures = 0u32;

    println!(
        "=== whatsapp-mcp-rs v{} Doctor ===",
        env!("CARGO_PKG_VERSION")
    );
    println!("Store dir: {}", store_dir.display());
    let resolved_url = check_doctor_discovery(&store_dir, api_url.as_deref(), &mut warnings);
    check_doctor_store_permissions(&store_dir, &mut warnings, &mut failures)?;
    check_doctor_sqlite(&store_dir, &mut warnings, &mut failures);
    check_doctor_session(&store_dir, &mut warnings);

    let token = load_existing_api_token(&store_dir, api_token.as_deref())?;
    let gateway = HttpWhatsAppGateway::new(resolved_url.clone(), token);
    match gateway.health().await {
        Ok(h) => println!(
            "[PASS] Daemon /api/health: status={:?}, jid={:?}, source={:?}, uptime={}s",
            h.protocol.status,
            h.protocol.connected_jid,
            h.protocol.version_source,
            h.protocol.uptime_seconds
        ),
        Err(e) => {
            println!("[FAIL] Daemon no responde en {resolved_url}: {e}");
            failures += 1;
        }
    }

    print_doctor_environment();
    println!("\nResumen Doctor: {failures} fallos, {warnings} advertencias");
    if failures > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn check_doctor_discovery(store_dir: &Path, api_url: Option<&str>, warnings: &mut u32) -> String {
    let discovered_url = read_active_api_url(store_dir);
    let resolved_url = resolve_api_url(store_dir, api_url, DEFAULT_API_URL);
    let url_source = if api_url.is_some_and(|s| !s.trim().is_empty()) {
        "CLI/env override"
    } else if discovered_url.is_some() {
        ".api_url autodiscovery"
    } else {
        "default port 18785"
    };
    println!("API URL: {resolved_url} (origen: {url_source})");
    if api_url_path(store_dir).exists() && discovered_url.is_none() {
        println!("[WARN] .api_url existe pero está vacío");
        *warnings += 1;
    }
    resolved_url
}

fn check_doctor_store_permissions(
    store_dir: &Path,
    warnings: &mut u32,
    failures: &mut u32,
) -> anyhow::Result<()> {
    if store_dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(store_dir)?.permissions().mode() & 0o777;
            if mode == 0o700 {
                println!("[PASS] Permisos store_dir: {mode:03o}");
            } else {
                println!("[WARN] Permisos store_dir: {mode:03o} (esperado 700)");
                *warnings += 1;
            }
        }
    } else {
        println!("[FAIL] store_dir no existe todavía");
        *failures += 1;
    }

    let tok_path = api_token_path(store_dir);
    if tok_path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&tok_path)?.permissions().mode() & 0o777;
            if mode == 0o600 {
                println!("[PASS] Bearer token en .api_token ({mode:03o})");
            } else {
                println!("[WARN] .api_token con permisos {mode:03o} (esperado 600)");
                *warnings += 1;
            }
        }
    } else {
        println!("[WARN] .api_token no encontrado");
        *warnings += 1;
    }
    Ok(())
}

fn check_doctor_sqlite(store_dir: &Path, warnings: &mut u32, failures: &mut u32) {
    let msg_db = store_dir.join("messages.db");
    if !msg_db.exists() {
        println!("[WARN] messages.db aún no existe");
        *warnings += 1;
        return;
    }
    match SqliteMessageStore::open(&msg_db) {
        Ok(store) => match store.stats() {
            Ok(st) => {
                println!(
                    "[PASS] messages.db WAL+FTS5: {} chats, {} msgs, {} contactos, {} LID mappings",
                    st.chats, st.messages, st.contacts, st.lid_mappings
                );
                if st.lid_mappings == 0 && store_dir.join("session.db").exists() {
                    println!(
                        "[WARN] lid_mappings=0 en messages.db (reinicia daemon para sincronizar)"
                    );
                    *warnings += 1;
                }
            }
            Err(e) => {
                println!("[FAIL] Error leyendo stats SQLite: {e}");
                *failures += 1;
            }
        },
        Err(e) => {
            println!("[FAIL] No se pudo abrir messages.db: {e}");
            *failures += 1;
        }
    }
}

fn check_doctor_session(store_dir: &Path, warnings: &mut u32) {
    let sess_db = store_dir.join("session.db");
    if !sess_db.exists() {
        println!("[WARN] session.db no encontrado (requiere vinculación QR/código)");
        *warnings += 1;
        return;
    }
    let own = SqliteMessageStore::read_own_pn_from_session_db(&sess_db);
    let own_lid = SqliteMessageStore::read_own_lid_from_session_db(&sess_db);
    let sess_health = SqliteMessageStore::read_session_health_from_session_db(&sess_db);
    println!(
        "[PASS] session.db presente (own_jid={own:?}, own_lid={own_lid:?}, wa_app_version={:?}, fetched_at={:?}, pending_e2ee_retries={})",
        sess_health.wa_app_version,
        sess_health.wa_version_fetched_at,
        sess_health.pending_e2ee_retries
    );
    if sess_health.pending_e2ee_retries > 0 {
        println!(
            "[WARN] Hay {} registro(s) en base_keys (reintentos E2EE pendientes; posible 'Waiting for this message')",
            sess_health.pending_e2ee_retries
        );
        *warnings += 1;
    }
    if let Some(upd) =
        whatsapp_mcp_rs::domain::updater::StagedUpdater::read_status_from_disk(store_dir)
        && upd.restart_pending
    {
        println!(
            "[INFO] Actualización v{} descargada y verificada por SHA-256 (reinicio pendiente bajo confirmación del usuario).",
            upd.available_version.as_deref().unwrap_or("unknown")
        );
    }
}

fn print_doctor_environment() {
    let installed_browsers = detect_installed_browsers();
    if installed_browsers.is_empty() {
        println!(
            "[INFO] Ningún navegador de escritorio detectado; se usará el lanzador del sistema"
        );
    } else {
        println!(
            "[PASS] Navegadores detectados: {}",
            installed_browsers
                .iter()
                .map(|b| format!("{} ({})", b.choice.as_str(), b.binary.display()))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    for tool_bin in ["ffmpeg", "whisper"] {
        if which_in_path(tool_bin) {
            println!("[PASS] Binario opcional '{tool_bin}' disponible en PATH");
        } else {
            println!("[INFO] Binario opcional '{tool_bin}' no encontrado en PATH");
        }
    }
}

fn read_hidden_secret(prompt: &str) -> anyhow::Result<String> {
    #[cfg(unix)]
    use std::io::IsTerminal;
    use std::io::Write;
    eprint!("{prompt}");
    drop(std::io::stderr().flush());

    #[cfg(unix)]
    let disable_echo = std::io::stdin().is_terminal();
    #[cfg(unix)]
    if disable_echo {
        drop(std::process::Command::new("stty").arg("-echo").status());
    }

    let mut line = String::new();
    let read_res = std::io::stdin().read_line(&mut line);

    #[cfg(unix)]
    if disable_echo {
        drop(std::process::Command::new("stty").arg("echo").status());
        eprintln!();
    }

    read_res.context("failed reading secret code from stdin")?;
    Ok(line.trim_end_matches(&['\r', '\n'][..]).to_string())
}

pub fn run_set_lock_code(store_dir: PathBuf) -> anyhow::Result<()> {
    let code = read_hidden_secret("Ingresa el código secreto para chats restringidos: ")?;
    if code.is_empty() {
        anyhow::bail!("el código secreto no puede estar vacío");
    }
    let confirm = read_hidden_secret("Confirma el código secreto: ")?;
    if code != confirm {
        anyhow::bail!("los códigos no coinciden");
    }
    let stored = StoredSecretCode::create_local(&code)?;
    let serialized = serde_json::to_string(&stored)?;
    let store = SqliteMessageStore::open(&store_dir.join("messages.db"))
        .context("failed opening messages.db")?;
    store.set_metadata(CHAT_LOCK_META_KEY, &serialized)?;
    println!("Código secreto guardado de forma segura (PBKDF2-HMAC-SHA512) en messages.db.");
    Ok(())
}

pub async fn run_unlock(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
    ttl_seconds: u64,
) -> anyhow::Result<()> {
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading daemon API token")?;
    let code = read_hidden_secret("Código secreto para desbloquear chats restringidos: ")?;
    if code.is_empty() {
        anyhow::bail!("el código secreto no puede estar vacío");
    }
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);
    let status = gateway
        .verify_locked_chats_code(&code, Some(ttl_seconds))
        .await
        .context("no se pudo desbloquear chats restringidos")?;
    println!(
        "Chats restringidos desbloqueados por {} segundos.",
        status.expires_in_seconds.unwrap_or(ttl_seconds)
    );
    Ok(())
}

pub async fn run_lock(
    store_dir: PathBuf,
    api_url: Option<String>,
    api_token: Option<String>,
) -> anyhow::Result<()> {
    let resolved_url = resolve_api_url(&store_dir, api_url.as_deref(), DEFAULT_API_URL);
    let token = load_existing_api_token(&store_dir, api_token.as_deref())
        .context("failed reading daemon API token")?;
    let gateway = HttpWhatsAppGateway::new(resolved_url, token);
    let res = gateway
        .lock_chats_session()
        .await
        .context("no se pudo cerrar la sesión de chats restringidos")?;
    println!("{}", res.message);
    Ok(())
}

pub fn run_browsers() {
    let installed = detect_installed_browsers();
    if installed.is_empty() {
        println!(
            "No supported desktop browsers (Chrome, Chromium, Brave, Edge, Firefox, Safari) detected."
        );
        println!("Fallback: system opener (`--browser system`) or pass `--browser-bin <PATH>`.");
        return;
    }
    println!("Detected browsers:");
    for b in installed {
        println!(
            "  - {:<8} [{}] {}",
            b.choice.as_str(),
            b.engine.as_str(),
            b.binary.display()
        );
    }
}

fn which_in_path(bin: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}
