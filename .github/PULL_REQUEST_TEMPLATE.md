## Summary

<!-- Describe what this change does and why. -->

## Security & Invariants Checklist

- [ ] Respects `unsafe_code = "forbid"`, `clippy::unwrap_used = "deny"`, and `clippy::dbg_macro = "deny"`
- [ ] Preserves `chat_lock` zero-oracle plausible deniability (no locked chat/message leakage)
- [ ] Enforces `--read-only`, `--allow-chats`, `--allow-recipients`, `--send-dirs`, and `--confirm-send` consistently across HTTP and MCP
- [ ] Keeps `TOOL_CATALOG` and eval cases in 1:1 parity with registered MCP tools
- [ ] No new unguarded `Host`/`Origin` bypasses, SSRF vectors, or secret leaks in logs

## Verification Executed

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --locked --all-targets -- -D warnings`
- [ ] `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked`
- [ ] `cargo nextest run --profile ci --locked` (or `cargo test --locked`)
- [ ] `cargo test --doc --locked`
- [ ] CLI E2E / live device checks (state exact scope vs isolated tests)

## Docs Parity

- [ ] `README.md`, `CHANGELOG.md`, and `docs/*` updated if public flags, routes, or MCP tools changed
