# Repository Instructions for Copilot (`whatsapp-mcp-rs`)

- Respect workspace lints in `Cargo.toml`: `unsafe_code = "forbid"`, `clippy::unwrap_used = "deny"`, `clippy::dbg_macro = "deny"`.
- Maintain strict security invariants (`src/domain/security.rs`, `src/daemon/http_api/`, `src/mcp/server/`):
  - `chat_lock` locked-chat endpoints and MCP tools must never leak chat/message existence (zero-oracle plausible deniability).
  - Keep `--read-only`, `--allow-chats`, `--allow-recipients`, `--send-dirs`, `--confirm-send`, `Host`/`Origin` DNS-rebinding checks, and SSRF webhook validation aligned across HTTP and MCP.
  - Keep `TOOL_CATALOG` in `src/mcp/server/discovery.rs` in 1:1 parity with all registered MCP tools (`tests/tool_selection_eval_tests.rs`).
- Cross-platform CI runs on Linux, macOS 15, and Windows (`--all-targets -- -D warnings`); gate Linux-only mutations cleanly with `#[cfg_attr(not(target_os = "linux"), allow(unused_mut))]`.
- Before finishing any change, verify locally:
  - `cargo fmt --check`
  - `cargo clippy --locked --all-targets -- -D warnings`
  - `cargo nextest run --profile ci --locked` (or `cargo test --locked`)
  - `cargo test --doc --locked`
