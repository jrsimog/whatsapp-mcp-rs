# Troubleshooting Guide (`whatsapp-mcp-rs`)

Practical fixes for the most common pairing, Signal encryption, media inspection, security, and update issues.

## 1. "Waiting for this message. This may take a while." on iPhone or Secondary Devices

**Cause:** Your linked device Signal session (`session.db`) drifted out of sync with your primary phone (for example after reinstalling WhatsApp, swapping phones, or running an older protocol version).

**Fix (zero message history loss):**
1. Run the built-in health check:
   ```bash
   whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store
   ```
2. Trigger a hot session relink (this resets only `session.db` while keeping `messages.db`, contacts, and media intact):
   - From your MCP client: call `relink_session`.
   - From the expired `/qr` browser window: click **Relink Session**.
   - From the CLI/API: `POST /api/auth/relink` with your Bearer token.
3. Scan the fresh QR code in **WhatsApp -> Linked Devices**.

## 2. PDF / Audio / Video Inspection Returns Partial Metadata Only

Multimodal media inspection uses local shell-free subprocesses:
- **PDF text and page rendering:** requires `pdftotext` and `pdftoppm` (`poppler-utils` on Debian/Ubuntu, `poppler` on macOS).
- **Audio/video metadata and keyframes:** requires `ffmpeg` and `ffprobe`.
- **Local voice note transcription (optional):** requires `whisper`, `whisper-cli`, or `faster-whisper` in `PATH`.

Verify `ffmpeg` and `whisper` availability with `doctor`, or verify all optional media binaries directly in `PATH`:
```bash
whatsapp-mcp-rs doctor
command -v pdftotext pdftoppm ffprobe ffmpeg whisper
```

The official Docker image (`ghcr.io/jrsimog/whatsapp-mcp-rs`) ships with both `ffmpeg` and `poppler-utils` preinstalled.

## 3. Daemon Refuses to Start on `0.0.0.0` or LAN IP

By design, `whatsapp-mcp-rs` **fails closed** when binding outside loopback (`127.0.0.1`, `localhost`, `[::1]`).

To intentionally expose the daemon beyond loopback:
1. Pass `--allow-remote` (or `WA_ALLOW_REMOTE=true`).
2. Supply a strong `--api-token` (at least 16 characters; auto-generated UUID tokens satisfy this).
3. Whitelist the external hostnames/origins in `--allowed-hosts` (`MCP_ALLOWED_HOSTS=wa.internal.local,10.0.0.5`) so the DNS-rebinding `Host`/`Origin` middleware accepts legitimate requests.

## 4. `403 Forbidden` on `/api/*` or `/mcp` with "blocked untrusted Host/Origin header"

The HTTP control plane validates `Host` and `Origin` headers against `MCP_ALLOWED_HOSTS` (default: `localhost`, `127.0.0.1`, `::1`, plus the configured `--api-bind` host) to stop browser DNS-rebinding attacks.

Add your reverse-proxy hostname via:
```bash
MCP_ALLOWED_HOSTS=my-host.tailnet.ts.net whatsapp-mcp-rs daemon ...
```

## 5. Locked / Restricted Chats Do Not Appear

Locked chats are strictly hidden across `list_chats`, `list_messages`, `search_contacts`, and MCP Resources until you explicitly unlock them out-of-band:
1. Configure a local PBKDF2 secret code once:
   ```bash
   whatsapp-mcp-rs set-lock-code
   ```
2. Unlock temporarily via CLI (`whatsapp-mcp-rs unlock --ttl-seconds 360`) or the browser prompt triggered by `unlock_locked_chats`. The AI agent never sees or receives your secret code.

## 6. Port `18785` Already in Use

By default, the daemon automatically falls back to a free ephemeral loopback port and writes the active URL to `store/.api_url`, which `whatsapp-mcp-rs mcp` discovers automatically. Pass `--strict-port` if you prefer the daemon to fail fast instead of falling back.

## 7. Staged Background Updates & Manual Restart

The daemon checks GitHub Releases in the background every 6 hours (opt out with `WA_NO_UPDATE_CHECK=1`), downloads and SHA-256 verifies new releases into `store/.updates/`, cleans up obsolete `.updates/v*` directories when a newer release supersedes an unapplied one (while preserving any previously verified binary if the newer download or checksum fails), and surfaces pending restarts via `get_health`, `whatsapp-mcp-rs doctor`, MCP `initialize` instructions, and a one-time notice per staged version on MCP tool calls.

It **never** restarts automatically while you are working. When you want to switch to the staged release:
- Call `apply_update(confirm_restart: true)` from MCP, or
- If installed in a root-owned path like `/usr/bin/whatsapp-mcp-rs`, follow the exact `sudo install ... && systemctl --user restart whatsapp-mcp-rs` command printed by `apply_update`.

## 8. Backing Up or Merging Message History Across Machines

Use the integrity-verified vault commands (HMAC-SHA256 optional via `WA_VAULT_PASSPHRASE` or `--passphrase`; prefer `WA_VAULT_PASSPHRASE` so secrets do not stay in shell history or process arguments):
```bash
WA_VAULT_PASSPHRASE="your-secret" whatsapp-mcp-rs vault export --output backup.wmv
WA_VAULT_PASSPHRASE="your-secret" whatsapp-mcp-rs vault merge --input backup.wmv
```
Merges are idempotent and preserve existing messages, contacts, and LID mappings without duplicates.

## 9. Outbound Webhooks Rejected or Signature Verification Failing

The daemon webhook dispatcher enforces strict SSRF and cryptographic checks:
1. **SSRF & HTTPS Enforcement:** `--webhook-url` must use `https://` and resolve only to public IP addresses (blocking `localhost`, `.local`, `.internal`, `169.254.169.254`, private RFC1918/ULA/CGNAT ranges, embedded URL credentials, and HTTP redirects). DNS results are pinned per delivery via `reqwest::ClientBuilder::resolve` to prevent DNS-rebinding TOCTOU attacks.
2. **HMAC Signature Verification:** When `--webhook-secret` (`WA_WEBHOOK_SECRET`) is set, verify `X-WA-Signature-256` (`sha256=<64-hex>`) by computing `HMAC-SHA256(secret, "{X-WA-Timestamp}." + raw_request_body)` using the exact raw bytes received on the wire.
3. **Privacy Default:** `message` webhook payloads omit message text bodies unless `--webhook-include-content` (`WA_WEBHOOK_INCLUDE_CONTENT=true`) is explicitly enabled.
