# whatsapp-mcp-rs

<!-- mcp-name: io.github.jrsimog/whatsapp-mcp-rs -->

Zero-dependency Python wrapper (`uvx` / `pipx` / `pip`) for the official `whatsapp-mcp-rs` native Rust WhatsApp daemon and Model Context Protocol (MCP) server (`2026-07-28`), continuously contract-audited (`100/100 Grade A`) with [`pactox`](https://github.com/jrsimog/pactox).

## Usage

```bash
# Run without installing globally via uvx
uvx whatsapp-mcp-rs daemon
uvx whatsapp-mcp-rs mcp

# Or install via pipx / uv tool
uv tool install whatsapp-mcp-rs
whatsapp-mcp-rs doctor
```

## Security

On first run, this stdlib-only wrapper downloads the pinned release archive matching `pyproject.toml` from `https://github.com/jrsimog/whatsapp-mcp-rs/releases`, verifies the SHA-256 digest against `SHA256SUMS.txt` using constant-time `hmac.compare_digest`, restricts redirects strictly to GitHub release hosts over HTTPS, and executes the native Rust binary directly.

## Environment Variables

- `WHATSAPP_MCP_RS_BINARY_PATH`: use a local `whatsapp-mcp-rs` binary and skip downloading.
- `WHATSAPP_MCP_RS_CACHE_DIR`: override the directory used to cache the verified binary.

## Links

- Repository: https://github.com/jrsimog/whatsapp-mcp-rs
- Documentation: https://jrsimog.github.io/whatsapp-mcp-rs/
- Support: https://ko-fi.com/jrsimog · https://paypal.me/jrsimog
- License: MIT
