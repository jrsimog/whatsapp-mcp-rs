# Technical Reference

Complete specification of MCP tools, official annotations, CLI subcommands, configuration precedence, environment variables, and local HTTP/MCP endpoints for `whatsapp-mcp-rs v0.4.0`.

## 1. MCP Tools Catalog

63 tools are registered in `WhatsAppMcpServer` across 7 toolsets (core baseline listed below; `v0.4.0` additions, opt-in toolsets, Resources, and Prompts are detailed in Section 6). With default flags (`--toolsets default`, `--confirm-send false`, `--read-only false`), **43 tools** are active (`confirm_send` is omitted from `tools/list` until `--confirm-send` is enabled, and `groups`, `contacts`, and `business` are opt-in).

### `core` Toolset (11 Tools)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `get_health` | Return live protocol status, `connected_jid`, `version_source`, `reconnect_attempts`, uptime, and SQLite counts | none | `true / false / true / false` |
| `get_usage_stats` | Return Linux RAM/CPU/disk snapshot, SQLite index counts, and per-tool call counts, error counts, p50/p95 latency, bytes, and estimated tokens | `window_hours: u64?` (default `24`) | `true / false / true / false` |
| `search_contacts` | Search contacts by name or phone number across both `@s.whatsapp.net` and LID-mapped entries (limit 50) | `query*: String` | `true / false / true / false` |
| `list_messages` | List or full-text FTS5 search messages (diacritic-insensitive) with time, chat, and sender filters | `after: ISO-8601?`, `before: ISO-8601?`, `sender_phone_number: String?`, `chat_jid: String?`, `query: String?`, `limit: usize?` (`20`, max `200`), `page: usize?` (`0`), `include_context: bool?` (`false`), `context_before: usize?` (`1`), `context_after: usize?` (`1`) | `true / false / true / false` |
| `list_chats` | List chats sorted by `last_active` or `name` (excludes `status@broadcast` and `@broadcast` by default) | `query: String?`, `limit: usize?` (`20`, max `200`), `page: usize?` (`0`), `include_last_message: bool?` (`true`), `sort_by: String?` (`"last_active"`), `include_broadcasts: bool?` (`false`) | `true / false / true / false` |
| `get_chat` | Retrieve chat metadata and optional latest message by JID (supports LID or PN lookup) | `chat_jid*: String`, `include_last_message: bool?` (`true`) | `true / false / true / false` |
| `get_direct_chat_by_contact` | Resolve a 1:1 direct chat by contact phone digits | `sender_phone_number*: String` | `true / false / true / false` |
| `get_contact_chats` | List all direct and group chats involving a contact JID | `jid*: String`, `limit: usize?` (`20`), `page: usize?` (`0`) | `true / false / true / false` |
| `get_last_interaction` | Retrieve the most recent stored message involving a contact or chat JID | `jid*: String` | `true / false / true / false` |
| `get_message_context` | Retrieve neighboring messages and reactions before and after a specific message ID | `message_id*: String`, `before: usize?` (`5`, max `100`), `after: usize?` (`5`, max `100`) | `true / false / true / false` |
| `list_groups` | List participating WhatsApp groups with subjects and participant counts (also refreshes chat names in SQLite) | none | `true / false / true / false` |

### `messaging` Toolset (4 Default Tools + `confirm_send`)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `send_message` | Send a text message, optionally quoting a message ID, mentioning users, or sending typing activity (`0` to `10` s) | `recipient*: String`, `message*: String`, `reply_to_message_id: String?`, `mentions: Vec<String>?`, `typing_seconds: u8?` (`0`) | `false / false / false / true` |
| `react_message` | Add or remove (empty `emoji`) a reaction emoji on a message | `chat_jid*: String`, `message_id*: String`, `emoji*: String`, `sender_jid: String?`, `from_me: bool?` (`false`) | `false / false / false / true` |
| `send_poll` | Create and send an interactive poll (`2` to `12` choices) | `recipient*: String`, `question*: String`, `options*: Vec<String>`, `selectable_count: u32?` (`1`) | `false / false / false / true` |
| `mark_read` | Send read receipts for one or more message IDs in a chat | `chat_jid*: String`, `message_ids*: Vec<String>`, `sender_jid: String?` | `false / false / true / true` |
| `confirm_send` | Execute a staged two-step draft using its single-use `confirm_token` (only exposed when `--confirm-send` is enabled) | `confirm_token*: String` | `false / true / false / true` |

### `media` Toolset (3 Tools)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `send_file` | Upload and send an image, video, audio, or document (enforces `check_send_file_allowed` sandbox; preserves PDF MIME and filename) | `recipient*: String`, `media_path*: String`, `caption: String?` | `false / false / false / true` |
| `send_audio_message` | Upload and send an Ogg Opus voice note (PTT); converts other audio formats via `ffmpeg` when needed | `recipient*: String`, `media_path*: String` | `false / false / false / true` |
| `download_media` | Download and decrypt stored media locally under `store/media/` (`0600`), with automatic `media_reupload` fallback and optional local `whisper` CLI transcription | `message_id*: String`, `chat_jid*: String`, `transcribe: bool?` (`false`) | `false / false / true / true` |

### `admin` Toolset (4 Tools)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `edit_message` | Edit the text content of a previously sent message | `chat_jid*: String`, `message_id*: String`, `new_text*: String` | `false / true / false / true` |
| `delete_message` | Revoke a message for everyone (or as group admin via `admin_sender_jid`) and purge local FTS5 text | `chat_jid*: String`, `message_id*: String`, `admin_sender_jid: String?` | `false / true / false / true` |
| `forward_message` | Forward an existing stored text or media message without re-uploading CDN media | `source_chat_jid*: String`, `message_id*: String`, `target_recipient*: String` | `false / false / false / true` |
| `fetch_history` | Request older history messages before the oldest stored anchor message from the primary phone | `chat_jid*: String`, `count: u32?` (`25`, clamped `1..=100`) | `false / false / true / true` |

## 2. CLI Subcommands

| Subcommand | Role | Exit Behavior |
| :--- | :--- | :--- |
| `whatsapp-mcp-rs daemon [OPTIONS]` | Starts the WhatsApp Web supervisor, HTTP control API, pairing endpoints, and optional `/mcp` Streamable HTTP transport | Runs until `SIGINT`/`SIGTERM` or terminal protocol state; cleans `.api_url` on exit |
| `whatsapp-mcp-rs mcp [OPTIONS]` | Starts the `stdio` JSON-RPC MCP server; logs strictly to `stderr`; triggers read-only LID sync if `lid_mappings == 0` | Runs until stdin closes |
| `whatsapp-mcp-rs health [OPTIONS]` | Fetches `/api/health` and prints formatted JSON diagnostics | `0` on success, non-zero if unreachable |
| `whatsapp-mcp-rs stats [OPTIONS]` | Fetches `/api/stats` (falls back to local `messages.db` if daemon is offline) and prints resource + per-tool telemetry table or `--json` | `0` on success |
| `whatsapp-mcp-rs doctor [OPTIONS]` | Audits `store_dir` (`700`) and `.api_token` (`600`), `.api_url` origin, SQLite WAL + LID count, `session.db`, daemon `/api/health`, `ffmpeg`, and `whisper` | `0` if 0 failures, `1` if any `[FAIL]` check |

## 3. Configuration Reference and Precedence

Resolution order from highest to lowest priority:
1. Explicit CLI flag (`--api-url`, `--store-dir`, etc.)
2. Matching environment variable (`WA_MCP_API_URL`, `WA_MCP_STORE_DIR`, etc.)
3. Automatic store discovery files (`store/.api_url` written at bind time, `store/.api_token` auto-provisioned UUID v4)
4. Compiled default value

| Flag | Env Var | Subcommands | Default | Allowed Values / Notes |
| :--- | :--- | :--- | :--- | :--- |
| `--store-dir` | `WA_MCP_STORE_DIR` | All | `./store` | Directory path (`0700` enforced on Unix) |
| `--api-bind` | `WA_MCP_API_BIND` | `daemon` | `127.0.0.1:18785` | Host and port for HTTP listener |
| `--strict-port` | `WA_MCP_STRICT_PORT` | `daemon` | `false` | Fail on `AddrInUse` instead of ephemeral `:0` fallback |
| `--api-url` | `WA_MCP_API_URL` | `mcp`, `health`, `stats`, `doctor` | Auto `.api_url` / `http://127.0.0.1:18785` | Base URL of daemon HTTP API |
| `--api-token` | `WA_MCP_API_TOKEN` | All | `store/.api_token` | Non-empty secret string |
| `--enable-http-mcp` | `WA_ENABLE_HTTP_MCP` | `daemon` | `true` | Mounts `/mcp` Streamable HTTP MCP endpoint |
| `--toolsets` | `WA_MCP_TOOLSETS` | `daemon`, `mcp` | `default` | `default`, `all`, or comma-separated `core,messaging,media,admin,groups,contacts,business` |
| `--read-only` | `WA_MCP_READ_ONLY` | `daemon`, `mcp` | `false` | Removes mutating tools and rejects HTTP writes |
| `--allow-recipients` | `WA_ALLOW_RECIPIENTS` | `daemon`, `mcp` | None | Comma-separated phone numbers or JIDs |
| `--allow-chats` | `WA_ALLOW_CHATS` | `daemon`, `mcp` | None | Comma-separated chat JIDs for read+write scoping |
| `--send-dirs` | `WA_SEND_DIRS` | `daemon`, `mcp` | None | Path-list (`:` on Unix, `;` on Windows) of canonical allowed directories |
| `--confirm-send` | `WA_CONFIRM_SEND` | `daemon`, `mcp` | `false` | Enables two-step draft + `confirm_send` token flow |
| `--no-scrub` | `WA_NO_SCRUB` | `daemon`, `mcp` | `false` | Disables Unicode spoofing scrubber (scrubbing is on by default) |
| `--qr-mode` | `WA_QR_MODE` | `daemon` | `web` | `web`, `terminal`, or `none` |
| `--pair-phone` | `WA_PAIR_PHONE` | `daemon` | None | Phone digits with country code (`>= 7` digits) |
| `--device-name` | `WA_DEVICE_NAME` | `daemon` | `whatsapp-mcp-rs (<OS>) [<4-char-host>]` | Device label shown in Linked Devices following WhatsApp style (e.g. `whatsapp-mcp-rs (Linux) [work]`) |
| `--device-tag` | `WA_DEVICE_TAG` | `daemon` | First 4 chars of hostname | Overrides `[tag]` suffix; pass `none` or `""` to omit |
| `--device-platform` | `WA_DEVICE_PLATFORM` | `daemon` | `desktop` | `desktop`, `chrome`, `firefox`, `safari`, `edge`, `opera`, `catalina` |
| `--wa-version` | `WA_VERSION` | `daemon` | Auto `sw.js` | `MAJOR.MINOR.PATCH` string |
| `--window-hours` | none | `stats` | `24` | Clamped `1..=8760` hours |
| `--json` | none | `stats` | `false` | Emit raw `UsageSummary` JSON |

## 4. HTTP Control Plane and Streamable HTTP `/mcp`

All `/api/*` and `/mcp` routes enforce `Authorization: Bearer <token>` (`401 Unauthorized` when missing or mismatched).

| Method & Path | Purpose | Status Codes |
| :--- | :--- | :--- |
| `GET /api/health` | JSON `HealthResponse` (`protocol` + `store`) | `200`, `401` |
| `GET /api/stats?window_hours=24` | JSON `UsageSummary` (`resources`, `store`, `by_tool`) | `200`, `401` |
| `GET /api/groups` | List participating `GroupInfo` records | `200`, `401`, `502` |
| `POST /api/send` | Send text (`typing_seconds`, `reply_to_message_id`, `mentions`) or `media_path` (sandboxed) | `200`, `400`, `401`, `404`, `502` |
| `POST /api/send-audio` | Send Ogg Opus PTT voice note (`media_path` sandboxed) | `200`, `400`, `401`, `404`, `502` |
| `POST /api/send-poll` | Create interactive poll (`recipient`, `question`, `options`, `selectable_count`) | `200`, `400`, `401`, `502` |
| `POST /api/download` | Download media (`message_id`, `chat_jid`, `transcribe`) | `200`, `400`, `401`, `404`, `502` |
| `POST /api/react` | Send or remove reaction | `200`, `400`, `401`, `502` |
| `POST /api/edit` | Edit sent message text | `200`, `400`, `401`, `502` |
| `POST /api/delete` | Revoke message for everyone | `200`, `400`, `401`, `502` |
| `POST /api/forward` | Forward stored message | `200`, `400`, `401`, `404`, `502` |
| `POST /api/mark-read` | Mark message IDs as read | `200`, `400`, `401`, `502` |
| `POST /api/fetch-history` | Request history backfill from primary phone | `200`, `400`, `401`, `404`, `502` |
| `POST / GET /mcp` | `rmcp` Streamable HTTP MCP transport (`Host` loopback allowlist + `Origin` rejection) | `200`, `401`, `421` (invalid Host/Origin) |
| `GET /qr?token=...` | One-time HTML QR pairing view (`Cache-Control: no-store`, `X-Frame-Options: DENY`, auto `es`/`en` i18n) | `200`, `403`, `410` (already linked) |
| `GET /qr/ws?token=...` | Exclusive WebSocket pairing stream (`SocketLease`) | `101`, `403`, `409` (active socket), `410` |
| `GET / POST /unlock?token=...` | Zero-oracle local restricted-chat unlock view and PBKDF2 verifier (`no-store`, `DENY`, auto `es`/`en` i18n) | `200`, `400`, `403`, `429` |
| `GET /assets/logo.png` | Embedded brand logo PNG (`image/png`, `X-Content-Type-Options: nosniff`) | `200` |
| `GET/POST /api/locked/*` | Daemon locked-chat session control (`status`, `request-unlock`, `verify`, `lock`; Bearer auth) | `200`, `400`, `401` |

## 6. v0.4.0 Additions

### New CLI Subcommands and Flags
- `whatsapp-mcp-rs browsers`: detect installed desktop browsers (Chrome, Chromium, Brave, Edge, Firefox, Safari).
- `whatsapp-mcp-rs set-lock-code`: configure a local PBKDF2-HMAC-SHA512 secret code for restricted/locked chats.
- `whatsapp-mcp-rs unlock [--ttl-seconds 360]` / `whatsapp-mcp-rs lock`: temporarily unlock (default 6 min, min 3 min, max 15 min; browser `/unlock` form offers `6 / 7 / 8 / 9 min` quick badges, a custom `3-15 min` progress slider, and a secret-code visibility toggle) or immediately re-lock restricted chats on the running daemon via hidden terminal input.
- `daemon --browser <auto|chrome|chromium|brave|edge|firefox|safari|system>` (`WA_BROWSER`) and `--browser-bin <PATH>` (`WA_BROWSER_BIN`).
- `daemon` / `mcp --max-sends-per-minute <N>` (`WA_MAX_SENDS_PER_MINUTE`, default `30`, `0` disables) for anti-ban outbound send rate limiting.
- `--toolsets` now defaults to `default` (`core,messaging,media,admin`), with opt-in `groups`, `contacts`, and `business` toolsets (or `all`).

### New MCP Tools by Toolset
- **`core` (default):** `unlock_locked_chats`, `lock_locked_chats`, `list_calls`, `list_statuses`, `get_poll_results`, plus `list_chats` filters (`unread_only`, `include_archived`, `archived_only`, `locked_only`) and `list_messages` filter (`starred_only`).
- **`messaging` (default):** `send_location`, `send_contact`, `vote_poll`, `create_event`, `respond_event`.
- **`media` (default):** `post_status`, `revoke_status`, plus `download_media(inline_image: true)` and MIME extension preservation.
- **`admin` (default):** `archive_chat`, `pin_chat`, `mute_chat`, `lock_chat`, `star_message`, `mark_chat_as_read`, `delete_message_for_me`, `clear_chat`, `delete_chat`.
- **`groups` (opt-in):** `get_group_info`, `create_group`, `update_group_subject`, `update_group_description`, `manage_group_participants`, `get_group_invite_link`, `get_group_membership_requests`, `leave_group`.
- **`contacts` (opt-in):** `save_contact`, `remove_contact`, `list_blocked_contacts`, `set_contact_blocked`, `get_profile_picture`, `update_profile`, `list_newsletters`, `manage_newsletter`.
- **`business` (opt-in):** `get_business_catalog`, `get_business_collections`, `get_business_order`.

### New Daemon HTTP Endpoints
- Locked chats: `GET /api/locked/status`, `POST /api/locked/request-unlock`, `POST /api/locked/verify`, `POST /api/locked/lock`, `GET /unlock?token=...`, `POST /unlock?token=...`.
- Chat and message organization: `/api/chat/{archive,pin,mute,lock,mark-read,clear,delete}`, `/api/message/{star,delete-for-me}`.
- Statuses, polls, and events: `/api/status/{text,media,revoke}`, `/api/poll/{vote,results}`, `/api/event/{create,respond}`.
- Groups, contacts, newsletters, business, and rich messaging: `/api/send-location`, `/api/send-contact`, `/api/group/{info,create,subject,description,participants,invite-link,requests,leave}`, `/api/contact/{save,remove,block}`, `GET /api/contacts/blocked`, `/api/profile/{picture,update}`, `GET /api/newsletters`, `/api/newsletter/manage`, `/api/business/{catalog,collections,order}`.

### MCP Resources and Prompts
- **Resources (`resources/list`, `resources/read`):** `whatsapp://health`, `whatsapp://chats/recent`, `whatsapp://chats/unread`.
- **Prompts (`prompts/list`, `prompts/get`):** `unread_digest`, `chat_summary` (`chat_jid`), `draft_reply` (`chat_jid`, optional `tone`).
