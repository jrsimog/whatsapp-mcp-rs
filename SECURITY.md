# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `0.5.x` | Yes |
| `0.4.x` | Security fixes |
| `< 0.4.0` | No |

## Reporting a Vulnerability

Please do **not** report security vulnerabilities through public GitHub issues or pull requests.

Instead, open a private report using GitHub Security Advisories:

- https://github.com/jrsimog/whatsapp-mcp-rs/security/advisories/new

Include as much detail as possible:

- Affected component (`daemon`, `mcp` server, `domain::security`, `chat_lock`, `vault`, `updater`, or binary wrappers)
- Version or commit SHA
- Minimal reproduction steps or configuration flags
- Expected versus actual behavior

## Scope

Security reports are welcome for:

- Prompt-injection fencing, Unicode scrubbing, cross-chat reply-quote isolation, or two-step `--confirm-send` bypasses
- Zero-oracle restricted chat locker (`chat_lock` PBKDF2-HMAC-SHA512, out-of-band `/unlock`, visibility leaks)
- HTTP control plane (`/api/*`) and Streamable HTTP (`/mcp`) bearer authentication, scoped `--read-only-api-token`, or `Host`/`Origin` DNS-rebinding guards
- File-send path canonicalization, `--send-dirs` sandboxing, or sensitive file denylists
- Vault export/merge (`SHA-256`, `HMAC-SHA256`, and `PBKDF2` + `AES-256-GCM` Schema `v2` encryption)
- Background staged auto-updater (`SHA-256` verification, downgrade protection, atomic swap)
- Signed outbound webhooks (`SSRF` protection, `HMAC-SHA256` signatures)
- MCP contract schema integrity and tool-metadata safety (`mcp.lock.json`, `.pactox.toml`, and [`pactox`](https://github.com/jrsimog/pactox) SARIF CI gates)
- Shell installer (`install.sh`) and binary wrappers (`packaging/npm`, `packaging/pypi`)

## Response Expectations

- Initial acknowledgment within 72 hours
- Triage and remediation timeline shared through the private advisory thread
- Coordinated disclosure once a patched release is published

## Architecture & Threat Model

For a complete breakdown of the threat model, defense layers, file permission invariants (`0700` / `0600`), and recommended hardening flags, see [`docs/SECURITY.md`](docs/SECURITY.md).
