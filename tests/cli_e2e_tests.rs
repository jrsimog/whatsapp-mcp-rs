use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use chrono::Utc;
use serde_json::Value;
use tempfile::TempDir;

use whatsapp_mcp_rs::storage::sqlite::{SqliteMessageStore, UpsertMessage};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_whatsapp-mcp-rs")
}

#[test]
fn cli_version_and_help_expose_core_subcommands() {
    let ver = Command::new(bin())
        .arg("--version")
        .output()
        .expect("failed running whatsapp-mcp-rs --version");
    assert!(ver.status.success(), "--version failed: {ver:?}");
    let ver_stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(
        ver_stdout.contains("whatsapp-mcp-rs"),
        "unexpected --version output: {ver_stdout}"
    );

    let help = Command::new(bin())
        .arg("--help")
        .output()
        .expect("failed running whatsapp-mcp-rs --help");
    assert!(help.status.success(), "--help failed: {help:?}");
    let help_stdout = String::from_utf8_lossy(&help.stdout);
    for cmd in [
        "daemon", "mcp", "health", "stats", "browsers", "doctor", "vault",
    ] {
        assert!(
            help_stdout.contains(cmd),
            "--help missing subcommand `{cmd}`: {help_stdout}"
        );
    }
}

#[test]
fn cli_browsers_runs_without_error() {
    let out = Command::new(bin())
        .arg("browsers")
        .output()
        .expect("failed running whatsapp-mcp-rs browsers");
    assert!(out.status.success(), "browsers failed: {out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Detected browsers") || stdout.contains("No supported desktop browsers"),
        "unexpected browsers output: {stdout}"
    );
}

#[test]
fn cli_vault_export_and_merge_roundtrip_and_tamper_rejection() {
    let src_dir = TempDir::new().expect("create src tempdir");
    let dst_dir = TempDir::new().expect("create dst tempdir");
    let bundle_dir = TempDir::new().expect("create bundle tempdir");
    let bundle_path = bundle_dir.path().join("backup.wmv");

    let src_db_path = src_dir.path().join("messages.db");
    let src_store = SqliteMessageStore::open(&src_db_path).expect("open source messages.db");
    src_store
        .upsert_lid_mapping("100000000000123@lid", "15550001234@s.whatsapp.net")
        .expect("seed lid mapping");
    src_store
        .upsert_message(&UpsertMessage {
            id: "CLI-E2E-MSG-1".to_string(),
            chat_jid: "15550001234@s.whatsapp.net".to_string(),
            chat_name: Some("CLI E2E Peer".to_string()),
            sender: "15550001234@s.whatsapp.net".to_string(),
            content: "portable vault roundtrip test".to_string(),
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
        .expect("seed source message");
    drop(src_store);

    let export = Command::new(bin())
        .args(["vault", "export", "--store-dir"])
        .arg(src_dir.path())
        .arg("--output")
        .arg(&bundle_path)
        .env("WA_VAULT_PASSPHRASE", "e2e-vault-pass")
        .output()
        .expect("run vault export");
    assert!(
        export.status.success(),
        "vault export failed: {}",
        String::from_utf8_lossy(&export.stderr)
    );
    assert!(bundle_path.is_file(), "bundle file was not created");

    let bad_merge = Command::new(bin())
        .args(["vault", "merge", "--store-dir"])
        .arg(dst_dir.path())
        .arg("--input")
        .arg(&bundle_path)
        .env("WA_VAULT_PASSPHRASE", "wrong-passphrase")
        .output()
        .expect("run vault merge with wrong passphrase");
    assert!(
        !bad_merge.status.success(),
        "vault merge must fail closed with wrong passphrase"
    );

    let good_merge = Command::new(bin())
        .args(["vault", "merge", "--store-dir"])
        .arg(dst_dir.path())
        .arg("--input")
        .arg(&bundle_path)
        .env("WA_VAULT_PASSPHRASE", "e2e-vault-pass")
        .output()
        .expect("run vault merge with valid passphrase");
    assert!(
        good_merge.status.success(),
        "vault merge failed: {}",
        String::from_utf8_lossy(&good_merge.stderr)
    );

    let dst_store =
        SqliteMessageStore::open(&dst_dir.path().join("messages.db")).expect("open dst db");
    let merged_msg = dst_store
        .get_message_by_id_and_chat("CLI-E2E-MSG-1", "15550001234@s.whatsapp.net")
        .expect("query merged message")
        .expect("merged message missing");
    assert_eq!(merged_msg.content, "portable vault roundtrip test");
}

#[test]
fn cli_daemon_rejects_remote_bind_without_allow_remote() {
    let dir = TempDir::new().expect("create tempdir");
    let out = Command::new(bin())
        .args(["daemon", "--store-dir"])
        .arg(dir.path())
        .args(["--api-bind", "0.0.0.0:19999", "--qr-mode", "none"])
        .output()
        .expect("run daemon with remote bind");
    assert!(
        !out.status.success(),
        "daemon must fail closed on non-loopback bind without --allow-remote"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--allow-remote") || stderr.contains("non-loopback"),
        "expected fail-closed remote bind error in stderr, got: {stderr}"
    );
}

#[test]
fn cli_mcp_stdio_initialize_and_lean_tools_list() {
    let dir = TempDir::new().expect("create tempdir");
    let mut child = Command::new(bin())
        .args(["mcp", "--store-dir"])
        .arg(dir.path())
        .args(["--api-token", "cli-e2e-test-token", "--toolsets", "lean"])
        .env("WA_NO_UPDATE_CHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn whatsapp-mcp-rs mcp stdio");

    let mut stdin = child.stdin.take().expect("open child stdin");
    let stdout = child.stdout.take().expect("open child stdout");
    let mut reader = BufReader::new(stdout);

    let init_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {
                "name": "cli-e2e-test",
                "version": "0.1.0"
            }
        }
    });
    writeln!(stdin, "{init_req}").expect("write initialize request");
    stdin.flush().expect("flush initialize request");

    let mut init_line = String::new();
    reader
        .read_line(&mut init_line)
        .expect("read initialize response");
    let init_resp: Value =
        serde_json::from_str(init_line.trim()).expect("parse initialize JSON response");
    assert_eq!(init_resp["id"], 1, "unexpected initialize id: {init_resp}");
    assert!(
        init_resp.get("result").is_some(),
        "initialize returned error: {init_resp}"
    );

    let initialized_notif = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    writeln!(stdin, "{initialized_notif}").expect("write initialized notification");

    let list_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });
    writeln!(stdin, "{list_req}").expect("write tools/list request");
    stdin.flush().expect("flush tools/list request");

    let mut list_line = String::new();
    reader
        .read_line(&mut list_line)
        .expect("read tools/list response");
    let list_resp: Value =
        serde_json::from_str(list_line.trim()).expect("parse tools/list JSON response");
    assert_eq!(list_resp["id"], 2, "unexpected tools/list id: {list_resp}");
    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("tools/list result.tools must be an array");
    assert_eq!(
        tools.len(),
        14,
        "lean profile must expose exactly 14 tools, got {}",
        tools.len()
    );
    assert!(
        tools.iter().any(|t| t["name"] == "discover_tools"),
        "lean profile must include discover_tools"
    );

    drop(stdin);
    let status = child.wait().expect("wait for mcp stdio shutdown");
    assert!(status.success(), "mcp stdio exited with failure: {status}");
}

/// Ensures remote daemon mode rejects a short read-only API token when --allow-remote is set.
#[test]
fn cli_daemon_rejects_short_read_only_api_token_with_allow_remote() {
    let dir = TempDir::new().expect("create tempdir");
    let mut child = Command::new(bin())
        .args(["daemon", "--store-dir"])
        .arg(dir.path())
        .args([
            "--api-bind",
            "0.0.0.0:18799",
            "--allow-remote",
            "--qr-mode",
            "none",
            "--api-token",
            "strong-primary-token-12345",
            "--read-only-api-token",
            "short",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn daemon with weak read-only token");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll daemon child status") {
            break Some(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };

    let status = status.expect(
        "daemon must exit promptly and reject weak --read-only-api-token with --allow-remote",
    );
    assert!(
        !status.success(),
        "daemon must reject weak --read-only-api-token with --allow-remote"
    );
}
