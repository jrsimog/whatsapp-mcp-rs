# Troubleshooting Guide (`whatsapp-mcp-rs`)

Practical fixes for the most common pairing, Signal encryption, anti-ban safety gates, media inspection, security, vault encryption, and update issues.

## 1. "Waiting for this message. This may take a while." on iPhone or Secondary Devices

**Cause:** Your linked device Signal session (`session.db`) drifted out of sync with your primary phone (for example after reinstalling WhatsApp, swapping phones, or running an older protocol version).

**Fix (zero message history loss):**
1. Run the built-in health check:
   ```bash
   whatsapp-mcp-rs doctor --store-dir ~/.config/whatsapp-mcp-rs/store
   ```
2. Trigger a hot session relink (this resets only `session.db` while keeping `messages.db`, `scheduled_messages`, contacts, and media intact):
   - From your MCP client: call `relink_session`.
   - From the expired `/qr` browser window: click **Relink Session**.
   - From the CLI/API: `POST /api/auth/relink` with your Bearer token.
3. Scan the fresh QR code in **WhatsApp -> Linked Devices**.

When a session terminates with `session_logged_out`, the daemon returns an actionable remediation hint pointing to `relink_session`, `POST /api/auth/relink`, or `/qr/relink`. With `--auto-relink-on-logout` (or `--qr-mode auto` in a GUI session), the daemon attempts at most one automatic session reset while leaving `messages.db` and `scheduled_messages` intact; it never wipes sessions on `TemporaryBan`, `ClientOutdated`, `StreamReplaced`, or `AccountLocked`. Pass `--no-auto-relink` (`WA_NO_AUTO_RELINK=true`) to disable automatic relinking explicitly.

## 2. Outbound Sends Blocked by Kill-Switch, Daily Budget, or Circuit Breaker

`v0.5.0+` protects your WhatsApp account with `OutboundSafetyController`:
- **Inspect current state:** call `get_health` (`outbound_safety` block) or `whatsapp-mcp-rs health` to inspect `kill_switch_enabled`, `circuit_breaker_open`, `sends_last_minute`, `sends_last_24h`, and `circuit_cooldown_remaining_secs`.
- **Kill-switch active (`outbound send kill-switch is engaged`):** resume delivery via MCP (`set_outbound_kill_switch(enabled: false)`) or HTTP (`POST /api/security/kill-switch` with `{"enabled":false}`).
- **3-strike circuit breaker open:** after 3 consecutive upstream protocol/socket send errors, sends pause for **60 seconds** automatically so the connection can stabilize without hammering WhatsApp servers.
- **Cross-chat quote rejected (`reply_to_message_id belongs to a different chat`):** `validate_reply_quote_isolation` blocks quoting a message ID from one conversation inside another conversation. Pass a `reply_to_message_id` from the same recipient thread (PN and LID aliases of the same contact are matched automatically).

## 3. PDF / Audio / Video Inspection Returns Partial Metadata Only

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

## 4. Daemon Refuses to Start on `0.0.0.0` or LAN IP

By design, `whatsapp-mcp-rs` **fails closed** when binding outside loopback (`127.0.0.1`, `localhost`, `[::1]`).

To intentionally expose the daemon beyond loopback:
1. Pass `--allow-remote` (or `WA_ALLOW_REMOTE=true`).
2. Supply a strong `--api-token` (at least 16 characters; auto-generated UUID tokens satisfy this).
3. Whitelist the external hostnames/origins in `--allowed-hosts` (`MCP_ALLOWED_HOSTS=wa.internal.local,10.0.0.5`) so the DNS-rebinding `Host`/`Origin` middleware accepts legitimate requests.

## 5. `403 Forbidden` on `/api/*` or `/mcp`

Two independent guards return `403 Forbidden`:
1. **Untrusted `Host` / `Origin` header:** add your reverse-proxy hostname via `MCP_ALLOWED_HOSTS=my-host.tailnet.ts.net whatsapp-mcp-rs daemon ...`.
2. **Read-only Bearer token (`--read-only-api-token`):** tokens scoped as `BearerScope::ReadOnly` can query read endpoints and read-only `/mcp` tools, while any mutating `/api/*` action returns `403 Forbidden` by design. Use the primary `--api-token` when outbound writes are intended.

## 6. Locked / Restricted Chats Do Not Appear

Locked chats are strictly hidden across `list_chats`, `list_unanswered_chats`, `get_chat_analytics`, `export_chat`, `list_messages`, `search_contacts`, `completion/complete`, and MCP Resources/Templates until you explicitly unlock them out-of-band:
1. Configure a local PBKDF2 secret code once:
   ```bash
   whatsapp-mcp-rs set-lock-code
   ```
2. Unlock temporarily via CLI (`whatsapp-mcp-rs unlock --ttl-seconds 360`) or the browser prompt triggered by `unlock_locked_chats`. The AI agent never sees or receives your secret code.

## 7. Port `18785` Already in Use

By default, the daemon automatically falls back to a free ephemeral loopback port and writes the active URL to `store/.api_url`, which `whatsapp-mcp-rs mcp` discovers automatically. Pass `--strict-port` if you prefer the daemon to fail fast instead of falling back.

## 8. Staged Background Updates & Manual Restart

The daemon checks GitHub Releases in the background every 6 hours (opt out with `WA_NO_UPDATE_CHECK=1`), downloads and SHA-256 verifies new releases into `store/.updates/`, cleans up obsolete `.updates/v*` directories when a newer release supersedes an unapplied one (while preserving any previously verified binary if the newer download or checksum fails), and surfaces pending restarts via `get_health`, `whatsapp-mcp-rs doctor`, MCP `initialize` instructions, and a one-time notice per staged version on MCP tool calls.

It **never** restarts automatically while you are working. When you want to switch to the staged release:
- Call `apply_update(confirm_restart: true)` from MCP, or
- If installed in a root-owned path like `/usr/bin/whatsapp-mcp-rs`, follow the exact `sudo install ... && systemctl --user restart whatsapp-mcp-rs` command printed by `apply_update`.

## 9. Encrypted Backups (`vault export --encrypt` / `vault merge`)

Use schema `v2` AES-256-GCM encryption at rest (`PBKDF2-HMAC-SHA256` 600,000 rounds) whenever storing `.wmv` backups outside an encrypted disk (prefer `WA_VAULT_PASSPHRASE` over `--passphrase` so secrets stay out of shell history):
```bash
WA_VAULT_PASSPHRASE="your-strong-passphrase" whatsapp-mcp-rs vault export --output backup.wmv --encrypt
WA_VAULT_PASSPHRASE="your-strong-passphrase" whatsapp-mcp-rs vault merge --input backup.wmv
```
Merges are idempotent, automatically detect schema `v1` vs encrypted `v2`, and reject wrong passphrases or tampered bytes before touching `messages.db`.

## 10. Outbound Webhooks Rejected or Signature Verification Failing

The daemon webhook dispatcher enforces strict SSRF and cryptographic checks:
1. **SSRF & HTTPS Enforcement:** `--webhook-url` must use `https://` and resolve only to public IP addresses (blocking `localhost`, `.local`, `.internal`, `169.254.169.254`, private RFC1918/ULA/CGNAT ranges, embedded URL credentials, and HTTP redirects). DNS results are pinned per delivery via `reqwest::ClientBuilder::resolve` to prevent DNS-rebinding TOCTOU attacks.
2. **HMAC Signature & Replay Window Verification:** When `--webhook-secret` (`WA_WEBHOOK_SECRET`) is set, verify `X-WA-Signature-256` (`sha256=<64-hex>`) over `"{X-WA-Timestamp}." + raw_request_body` and reject stale timestamps outside your clock-skew tolerance (e.g., 300 seconds, matching `verify_webhook_signature_with_tolerance`).
3. **Privacy Default:** `message` webhook payloads omit message text bodies unless `--webhook-include-content` (`WA_WEBHOOK_INCLUDE_CONTENT=true`) is explicitly enabled.

## 11. `check_presence` / `/api/presence` Always Returns `unknown`

1. **Stealth presence reciprocity:** by default, the daemon connects with stealth `unavailable` presence (`stealth_presence: true`). WhatsApp hides remote online status and last seen unless this device advertises online presence via `--online-presence` (`WA_ONLINE_PRESENCE=true`).
2. **Invalid target or timeout:** presence checks accept individual phone numbers, `@s.whatsapp.net`, or `@lid` targets with `wait_seconds` in `1..=5`. Groups (`@g.us`), channels (`@newsletter`), and broadcasts (`@broadcast`) are rejected with HTTP `400`.
3. **Cooldown or locked chats:** probes enforce a 20-second per-JID cooldown in memory, and locked chats always return an identical zero-oracle `unknown` response until unlocked.
4. **CLI test:** run `whatsapp-mcp-rs presence 15550002222 --wait-seconds 3` against a running daemon.
