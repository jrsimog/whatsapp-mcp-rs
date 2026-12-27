# whatsapp-mcp-rs

Zero-dependency npm wrapper for the official `whatsapp-mcp-rs` native Rust binary: a high-performance WhatsApp daemon and Model Context Protocol (MCP) server (`2026-07-28`).

- **6.1 MB private RAM**, **5.70 ms MCP cold start**, local **SQLite WAL + FTS5** accent-folded search, and transparent `LID <-> PN` conversation unification
- **88 bilingual MCP tools** across modular toolsets (`lean`, `default`, `groups`, `contacts`, `business`, `automation`, `all`) plus URI resource templates, live subscriptions, completions, and prompts
- **Layered defense-in-depth & `100/100` `pactox` contract grade**: random-nonce prompt-injection fencing, pure-Rust Office/PDF/EPUB/Publisher document extraction, cross-chat reply-quote isolation, zero-oracle PBKDF2 restricted chat locker, runtime outbound kill-switch, anti-ban daily/per-minute rate caps with circuit breaker, scoped `--read-only-api-token`, `AES-256-GCM` encrypted `.wmv` vaults, and continuous MCP contract auditing via [`pactox`](https://github.com/jrsimog/pactox)

## Usage

```bash
# Start the WhatsApp protocol daemon
npx whatsapp-mcp-rs daemon

# Start the stdio MCP server
npx whatsapp-mcp-rs mcp

# Or install globally
npm install -g whatsapp-mcp-rs
whatsapp-mcp-rs doctor
```

## Security

On install (or first run), this wrapper downloads the pinned release archive matching `package.json` from `https://github.com/jrsimog/whatsapp-mcp-rs/releases`, verifies the SHA-256 checksum against `SHA256SUMS.txt` using constant-time comparison, restricts redirects strictly to GitHub release hosts over HTTPS, and executes the native binary directly.

## Environment Variables

- `WHATSAPP_MCP_RS_BINARY_PATH`: use a local `whatsapp-mcp-rs` binary and skip downloading.
- `WHATSAPP_MCP_RS_CACHE_DIR`: override the directory used to cache the verified binary.
- `WHATSAPP_MCP_RS_SKIP_DOWNLOAD`: set to `1` or `true` to skip downloading during `npm install`.

## Links

- Repository: https://github.com/jrsimog/whatsapp-mcp-rs
- Documentation: https://jrsimog.github.io/whatsapp-mcp-rs/
- Support: https://ko-fi.com/jrsimog · https://paypal.me/jrsimog
- License: MIT
