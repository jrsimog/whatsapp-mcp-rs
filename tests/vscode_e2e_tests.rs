#![allow(clippy::unwrap_used)]

//! End-to-end stdio MCP handshake tests mirroring Visual Studio Code's JSON-RPC 2.0 client.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_whatsapp-mcp-rs")
}

struct StdioSession {
    child: Child,
    stdin: Option<std::process::ChildStdin>,
    lines_rx: mpsc::Receiver<String>,
    stderr_handle: Option<std::thread::JoinHandle<String>>,
    raw_lines: Vec<String>,
}

impl StdioSession {
    fn spawn(store_dir: &TempDir, extra_args: &[&str]) -> Self {
        let mut child = Command::new(bin())
            .args(["mcp", "--store-dir"])
            .arg(store_dir.path())
            .args(extra_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed spawning whatsapp-mcp-rs mcp");

        let stdin = child.stdin.take().expect("missing child stdin");
        let stdout = child.stdout.take().expect("missing child stdout");
        let stderr = child.stderr.take().expect("missing child stderr");

        let (tx, lines_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        let stderr_handle = std::thread::spawn(move || {
            let mut buf = String::new();
            let mut reader = BufReader::new(stderr);
            let _ = std::io::Read::read_to_string(&mut reader, &mut buf);
            buf
        });

        Self {
            child,
            stdin: Some(stdin),
            lines_rx,
            stderr_handle: Some(stderr_handle),
            raw_lines: Vec::new(),
        }
    }

    fn send(&mut self, msg: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin already closed");
        writeln!(stdin, "{msg}").expect("failed writing JSON-RPC message");
        stdin.flush().expect("failed flushing JSON-RPC message");
    }

    fn recv_json(&mut self) -> Value {
        let line = self
            .lines_rx
            .recv_timeout(REQUEST_TIMEOUT)
            .expect("timed out waiting for JSON-RPC response on stdout");
        let parsed: Value = serde_json::from_str(line.trim())
            .unwrap_or_else(|err| panic!("non-JSON output leaked to stdout ({err}): {line:?}"));
        self.raw_lines.push(line);
        parsed
    }

    fn initialize_vscode(&mut self) -> Value {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "Visual Studio Code", "version": "1.100.0" }
            }
        }));
        let init = self.recv_json();
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }));
        init
    }

    fn finish(mut self) -> (ExitStatus, String, Vec<String>) {
        drop(self.stdin.take());
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("failed polling mcp child") {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("mcp stdio process did not exit cleanly after stdin EOF");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        while let Ok(extra) = self.lines_rx.try_recv() {
            if !extra.trim().is_empty() {
                let _: Value = serde_json::from_str(extra.trim()).unwrap_or_else(|err| {
                    panic!("trailing non-JSON output leaked to stdout ({err}): {extra:?}")
                });
                self.raw_lines.push(extra);
            }
        }
        let stderr = self
            .stderr_handle
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        (status, stderr, self.raw_lines.clone())
    }
}

impl Drop for StdioSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn vscode_mcp_stdio_handshake_default_profile_serves_valid_vscode_schemas() {
    let dir = TempDir::new().unwrap();
    let mut session = StdioSession::spawn(&dir, &["--api-url", "http://127.0.0.1:9"]);

    let init = session.initialize_vscode();
    assert_eq!(init["id"], 1);
    assert!(init["result"]["protocolVersion"].is_string());
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );

    session.send(&json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }));
    let ping = session.recv_json();
    assert_eq!(ping["id"], 2);
    assert_eq!(ping["result"], json!({}));

    session.send(&json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {} }));
    let list = session.recv_json();
    assert_eq!(list["id"], 3);
    let tools = list["result"]["tools"]
        .as_array()
        .expect("tools must be array");
    assert_eq!(
        tools.len(),
        52,
        "default profile must expose exactly 52 tools"
    );
    for tool in tools {
        let name = tool["name"].as_str().unwrap_or("<unnamed>");
        assert_eq!(
            tool["inputSchema"]["type"], "object",
            "tool {name} inputSchema.type must be object"
        );
        assert!(
            tool.get("annotations").is_some_and(Value::is_object),
            "tool {name} must expose annotations for VS Code"
        );
    }

    session.send(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "discover_tools",
            "arguments": { "query": "check if contact is online" }
        }
    }));
    let discover = session.recv_json();
    assert_eq!(discover["id"], 4);
    assert_ne!(discover["result"]["isError"], true);
    let discover_text = discover["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        discover_text.contains("check_presence"),
        "discover_tools missing check_presence: {discover_text}"
    );

    session.send(&json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "list_chats",
            "arguments": { "limit": 5 }
        }
    }));
    let chats = session.recv_json();
    assert_eq!(chats["id"], 5);
    assert_ne!(chats["result"]["isError"], true);

    let (status, stderr, raw_lines) = session.finish();
    assert_eq!(status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(
        raw_lines.len(),
        5,
        "expected exactly 5 JSON-RPC stdout lines"
    );
}

#[test]
fn vscode_mcp_stdio_read_only_contacts_profile_serves_check_presence() {
    let dir = TempDir::new().unwrap();
    let mut session = StdioSession::spawn(
        &dir,
        &[
            "--toolsets",
            "core,contacts",
            "--read-only",
            "--api-url",
            "http://127.0.0.1:9",
        ],
    );

    let init = session.initialize_vscode();
    assert_eq!(init["id"], 1);
    assert_eq!(
        init["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );

    session.send(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }));
    let list = session.recv_json();
    assert_eq!(list["id"], 2);
    let tools = list["result"]["tools"]
        .as_array()
        .expect("tools must be array");
    assert!(tools.iter().any(|t| t["name"] == "check_presence"));
    for forbidden in [
        "send_message",
        "save_contact",
        "remove_contact",
        "set_contact_blocked",
        "update_profile",
        "manage_newsletter",
    ] {
        assert!(
            !tools.iter().any(|t| t["name"] == forbidden),
            "read-only contacts profile must exclude {forbidden}"
        );
    }
    for tool in tools {
        let name = tool["name"].as_str().unwrap_or("<unnamed>");
        assert_eq!(
            tool["annotations"]["readOnlyHint"], true,
            "tool {name} must advertise readOnlyHint=true in read-only profile"
        );
    }

    session.send(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "check_presence",
            "arguments": { "jid": "56999999999@s.whatsapp.net", "wait_seconds": 9 }
        }
    }));
    let invalid_wait = session.recv_json();
    assert_eq!(invalid_wait["id"], 3);
    assert!(
        invalid_wait.get("error").is_some() || invalid_wait["result"]["isError"] == true,
        "expected validation failure for wait_seconds=9, got: {invalid_wait}"
    );

    session.send(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "check_presence",
            "arguments": { "jid": "56999999999@s.whatsapp.net", "wait_seconds": 1 }
        }
    }));
    let offline_call = session.recv_json();
    assert_eq!(offline_call["id"], 4);
    assert!(
        offline_call.get("error").is_some() || offline_call["result"]["isError"] == true,
        "expected offline error when no daemon runs on 127.0.0.1:9: {offline_call}"
    );

    session.send(&json!({ "jsonrpc": "2.0", "id": 5, "method": "ping" }));
    let ping = session.recv_json();
    assert_eq!(ping["id"], 5);
    assert_eq!(ping["result"], json!({}));

    let (status, stderr, raw_lines) = session.finish();
    assert_eq!(status.code(), Some(0), "stderr: {stderr}");
    assert_eq!(
        raw_lines.len(),
        5,
        "expected exactly 5 JSON-RPC stdout lines"
    );
}
