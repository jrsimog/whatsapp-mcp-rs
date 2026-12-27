# Contributing to `whatsapp-mcp-rs`

Thank you for your interest in contributing to `whatsapp-mcp-rs`. This project bridges personal WhatsApp accounts to AI agents, so we prioritize correctness, privacy, low memory usage, and strict defense-in-depth invariants.

## Before You Start

- **Questions or setup help:** use [GitHub Discussions](https://github.com/jrsimog/whatsapp-mcp-rs/discussions) instead of opening an issue.
- **Security vulnerabilities:** do **not** open a public issue. Follow [`SECURITY.md`](SECURITY.md) and report privately through [GitHub Security Advisories](https://github.com/jrsimog/whatsapp-mcp-rs/security/advisories/new).
- **Large changes:** open an issue or discussion first to align on design, MCP contract impact, and security boundaries.

## Development Environment

- Rust `1.95+` (Edition 2024)
- Optional: `cargo-nextest` for faster test runs and `pactox` for local MCP contract audits

Clone and build locally:

```bash
git clone https://github.com/jrsimog/whatsapp-mcp-rs.git
cd whatsapp-mcp-rs
cargo test --locked
```

## Non-Negotiable Code & Security Invariants

Every pull request must uphold the following invariants:

1. **Zero unsafe & panic-free production code:** respect `unsafe_code = "forbid"`, `clippy::unwrap_used = "deny"`, and `clippy::dbg_macro = "deny"`.
2. **Zero-oracle locked chats:** never leak existence, counts, unread indicators, or messages of restricted/locked chats (`chat_lock`).
3. **Consistent guardrails across HTTP and MCP:** preserve `--read-only`, `--allow-chats`, `--allow-recipients`, `--send-dirs`, `--kill-switch`, and two-step `--confirm-send`.
4. **Prompt-injection and DNS-rebinding defenses:** never bypass untrusted content fencing, `Host`/`Origin` validation, or outbound SSRF protections.
5. **MCP contract parity:** keep `TOOL_CATALOG`, evals, `mcp.lock.json`, and documentation in sync whenever tools, schemas, or flags change.
6. **Never commit personal data:** never include real phone numbers, JIDs, tokens, or WhatsApp session databases in commits, tests, or issue logs.

## Verification Checklist

Run these checks before opening a pull request:

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked
cargo nextest run --profile ci --locked   # or: cargo test --locked
cargo test --doc --locked
```

If you changed MCP tool definitions or descriptions, refresh and verify the contract lockfile with [`pactox`](https://github.com/jrsimog/pactox) so the `MCP Contract Audit` workflow stays green and within the token budget.

## Pull Request Process

1. Fork the repository and create a focused branch from `main`.
2. Keep commits clear and scoped (Conventional Commits such as `fix:`, `feat:`, `docs:`, `chore:` are preferred).
3. Update `README.md`, `CHANGELOG.md`, and `docs/*` when public flags, routes, or MCP tools change.
4. Fill out the pull request checklist completely and ensure all CI workflows pass.

## Code of Conduct

Participation in this repository is governed by the [Code of Conduct](CODE_OF_CONDUCT.md).
