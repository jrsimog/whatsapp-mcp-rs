# Technical Reference

Complete specification of MCP tools, official annotations, MCP `2026-07-28` resources/templates/completions/prompts, CLI subcommands, configuration precedence, environment variables, HTTP control endpoints, and outbound webhooks for `whatsapp-mcp-rs` (`v0.5.1`).

## 1. MCP Tools Catalog

**88 tools** are registered in `WhatsAppMcpServer` across **8 toolsets**. Startup flags `--toolsets`, `--read-only`, and `--confirm-send` prune excluded tools directly from `tools/list` via `ToolRouter::remove_route`.

### Toolset Presets Summary

| Preset (`--toolsets`) | Active Tools | Notes |
| :--- | :---: | :--- |
| **`default`** (`core,messaging,media,admin`) | **52** (`53` with `--confirm-send`) | Balanced default profile (`groups`, `contacts`, `business`, `automation` opt-in; `confirm_send` hidden unless `--confirm-send`) |
| **`lean`** (alias `compact`) | **14** | Ultra-compact daily profile (`discover_tools`, `get_health`, `list_chats`, `list_messages`, `get_message_context`, `search_contacts`, `send_message`, `react_message`, `mark_read`, `download_media`, `send_file`, `send_audio_message`, `unlock_locked_chats`, `lock_locked_chats`) |
| **`core`** | **19** | Read-only local search, fuzzy contacts, unanswered triage, chat analytics, calls, statuses, poll tallies, diagnostics, and locked-chat gate |
| **`all`** | **87** (`88` with `--confirm-send`) | Enables all 8 toolsets (`core`, `messaging`, `media`, `admin`, `groups`, `contacts`, `business`, `automation`) |

### `core` Toolset (19 Tools)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `discover_tools` | Rank and search all 88 MCP tools by natural-language intent (English or Spanish) and inspect how to enable disabled toolsets | `query*: String`, `toolset: String?`, `include_disabled: bool?` (`true`), `limit: usize?` (`8`, max `88`) | `true / false / true / false` |
| `get_health` | Return live protocol status, `connected_jid`, `version_source`, `reconnect_attempts`, uptime, SQLite counts, staged `update` status, and `outbound_safety` snapshot | none | `true / false / true / false` |
| `get_usage_stats` | Return Linux RAM/CPU/disk snapshot, SQLite index counts, and per-tool call counts, error counts, p50/p95 latency, bytes, and estimated tokens | `window_hours: u64?` (`24`) | `true / false / true / false` |
| `search_contacts` | Fuzzy multi-token search across contacts by name, phone digits, or LID-mapped entries (limit 50) | `query*: String` | `true / false / true / false` |
| `list_messages` | Search or list messages and attachment filenames via FTS5 (prefixes, `"exact phrases"`, `OR`, `-exclude`), BM25 relevance ranking, one-call contact/group name resolution, media-type, direction, starred, and match-centered token-saving snippet filters | `after: ISO-8601?`, `before: ISO-8601?`, `sender_phone_number: String?`, `chat_jid: String?`, `query: String?`, `media_type: String?`, `from_me: bool?`, `sort_by: String?` (`"recent"` \| `"relevance"`), `max_content_chars: usize?` (min `40`), `limit: usize?` (`20`, max `200`), `page: usize?` (`0`), `include_context: bool?` (`false`), `context_before: usize?` (`1`), `context_after: usize?` (`1`), `starred_only: bool?` (`false`) | `true / false / true / false` |
| `list_chats` | List chats sorted by `last_active` or `name` (excludes `status@broadcast`, `@broadcast`, and locked chats by default) | `query: String?`, `limit: usize?` (`20`, max `200`), `page: usize?` (`0`), `include_last_message: bool?` (`true`), `sort_by: String?` (`"last_active"`), `include_broadcasts: bool?` (`false`), `unread_only: bool?` (`false`), `include_archived: bool?` (`true`), `archived_only: bool?` (`false`), `locked_only: bool?` (`false`) | `true / false / true / false` |
| `get_chat` | Retrieve chat metadata and optional latest message by JID (supports LID or PN lookup) | `chat_jid*: String`, `include_last_message: bool?` (`true`) | `true / false / true / false` |
| `get_direct_chat_by_contact` | Resolve a 1:1 direct chat by contact phone digits | `sender_phone_number*: String` | `true / false / true / false` |
| `get_contact_chats` | List all direct and group chats involving a contact JID | `jid*: String`, `limit: usize?` (`20`, max `200`), `page: usize?` (`0`) | `true / false / true / false` |
| `get_last_interaction` | Retrieve the most recent stored message involving a contact or chat JID | `jid*: String` | `true / false / true / false` |
| `get_message_context` | Retrieve neighboring messages and reactions before and after a specific message ID | `message_id*: String`, `before: usize?` (`5`), `after: usize?` (`5`) | `true / false / true / false` |
| `list_unanswered_chats` | List active chats where the latest message is inbound (`is_from_me = false`), ordered by wait time | `min_wait_minutes: i64?` (`0`), `direct_only: bool?` (`false`), `include_archived: bool?` (`false`), `limit: usize?` (`20`, max `200`) | `true / false / true / false` |
| `get_chat_analytics` | Compute conversation volume, sent/received ratio, active days, peak UTC hour, media breakdown, and top participants | `chat_jid*: String`, `days: u32?` (all history when omitted) | `true / false / true / false` |
| `list_groups` | List participating WhatsApp groups with subjects and participant counts (also refreshes chat names in SQLite) | none | `true / false / true / false` |
| `unlock_locked_chats` | Request a zero-oracle out-of-band local browser unlock session for restricted/locked chats (hidden in `--read-only` mode) | `ttl_seconds: u64?` (`360`, clamped `180..=86400`), `wait_seconds: u64?` (`60`, max `180`), `open_browser: bool?` (`true`) | `false / false / false / false` |
| `lock_locked_chats` | Immediately re-lock all restricted/locked chats in memory (hidden in `--read-only` mode) | none | `false / false / true / false` |
| `list_calls` | List recent stored WhatsApp voice and video call records | `limit: usize?` (`20`, max `200`), `page: usize?` (`0`), `missed_only: bool?` (`false`) | `true / false / true / false` |
| `list_statuses` | List recent WhatsApp Status updates / stories from contacts | `sender: String?`, `after: ISO-8601?`, `limit: usize?` (`20`, max `200`), `page: usize?` (`0`) | `true / false / true / false` |
| `get_poll_results` | Decrypt (`HKDF` / `AES-GCM`) and tally votes for a WhatsApp poll | `chat_jid*: String`, `poll_message_id*: String` | `true / false / true / false` |

### `messaging` Toolset (9 Default Tools + Optional `confirm_send` = 10)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `send_message` | Send a text message with cross-chat quote isolation, optional mentions, and typing activity (`0` to `10` s) | `recipient*: String`, `message*: String`, `reply_to_message_id: String?`, `mentions: Vec<String>?`, `typing_seconds: u8?` (`0`) | `false / false / false / true` |
| `send_location` | Send a GPS map pin location to a WhatsApp chat | `recipient*: String`, `latitude*: f64`, `longitude*: f64`, `name: String?`, `address: String?` | `false / false / false / true` |
| `send_contact` | Share a vCard 3.0 contact card with a WhatsApp chat | `recipient*: String`, `display_name*: String`, `phone_number*: String`, `organization: String?` | `false / false / false / true` |
| `react_message` | Add or remove (empty `emoji`) a reaction emoji on a message | `chat_jid*: String`, `message_id*: String`, `emoji*: String`, `sender_jid: String?`, `from_me: bool?` (`false`) | `false / false / false / true` |
| `send_poll` | Create and send an interactive poll (`2` to `12` choices) | `recipient*: String`, `question*: String`, `options*: Vec<String>`, `selectable_count: u32?` (`1`) | `false / false / false / true` |
| `vote_poll` | Cast or clear votes on an existing WhatsApp poll | `chat_jid*: String`, `poll_message_id*: String`, `selected_options*: Vec<String>` | `false / false / true / true` |
| `create_event` | Create and send a WhatsApp calendar event | `chat_jid*: String`, `name*: String`, `description: String?`, `start_time: i64?`, `end_time: i64?`, `join_link: String?`, `extra_guests_allowed: bool?` | `false / false / false / true` |
| `respond_event` | Send an RSVP response to a WhatsApp calendar event | `chat_jid*: String`, `event_message_id*: String`, `response*: String` (`"going"`, `"not_going"`, `"maybe"`), `extra_guest_count: i32?` | `false / false / true / true` |
| `mark_read` | Send read receipts for one or more message IDs in a chat | `chat_jid*: String`, `message_ids*: Vec<String>`, `sender_jid: String?` | `false / false / true / true` |
| `confirm_send` | Execute a staged two-step draft using its single-use `confirm_token` (only exposed when `--confirm-send` is enabled) | `confirm_token*: String` | `false / true / false / true` |

### `media` Toolset (6 Tools)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `send_file` | Upload and send an image, video, audio, or document (enforces `check_send_file_allowed` + `--max-media-mb`; supports uncompressed `as_document` and ephemeral `view_once`) | `recipient*: String`, `media_path*: String`, `caption: String?`, `reply_to_message_id: String?`, `as_document: bool?` (`false`), `view_once: bool?` (`false`) | `false / false / false / true` |
| `send_audio_message` | Upload and send an Ogg Opus voice note (PTT; transcodes via `ffmpeg` if needed; supports quoting and `view_once`) | `recipient*: String`, `media_path*: String`, `reply_to_message_id: String?`, `view_once: bool?` (`false`) | `false / false / false / true` |
| `send_sticker` | Upload and send a static, animated, or native audio `.webp` sticker (`<= 1 MiB`) with optional companion `audio_path` (`<= 1 MiB`) and quote | `recipient*: String`, `media_path*: String`, `audio_path: String?`, `reply_to_message_id: String?` | `false / false / false / true` |
| `download_media` | Download and decrypt stored media locally under `store/media/` (`0600`), including companion audio tracks on audio stickers (`audio_file_path`), with `media_reupload` recovery, optional Whisper transcription, pure-Rust + Poppler validated document text extraction (`.pdf`, `.md`, `.txt`, `.json`, `.yaml`, `.toml`, `.docx`, `.odt`, `.rtf`, `.doc`, `.xlsx`, `.ods`, `.csv`, `.tsv`, `.xls`, `.pptx`, `.odp`, `.epub`, `.pub`), video keyframes, inline images, and inline audio (`<= 5 MB`) protected by hardened two-layer prompt-injection fencing | `message_id*: String`, `chat_jid*: String`, `transcribe: bool?` (`false`), `inline_image: bool?` (`false`), `extract_text: bool?` (`false`), `inline_audio: bool?` (`false`), `max_pages: u32?` (`10` text / `3` render), `max_frames: u32?` (`3`, max `5`) | `false / false / true / true` |
| `post_status` | Publish a text or image/video WhatsApp Status update (story) | `text: String?`, `background_argb: u32?`, `media_path: String?`, `caption: String?`, `recipients: Vec<String>?` | `false / false / false / true` |
| `revoke_status` | Delete/revoke a previously published WhatsApp Status update | `message_id*: String`, `recipients: Vec<String>?` | `false / true / true / true` |

### `admin` Toolset (18 Tools)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `edit_message` | Edit the text content of a previously sent message | `chat_jid*: String`, `message_id*: String`, `new_text*: String` | `false / true / false / true` |
| `delete_message` | Revoke a message for everyone (or as group admin via `admin_sender_jid`) and purge local FTS5 text | `chat_jid*: String`, `message_id*: String`, `admin_sender_jid: String?` | `false / true / false / true` |
| `forward_message` | Forward an existing stored text, media, or sticker message without re-uploading CDN media | `source_chat_jid*: String`, `message_id*: String`, `target_recipient*: String` | `false / false / false / true` |
| `fetch_history` | Request older history messages before the oldest stored anchor message from the primary phone (hidden in `--read-only` mode) | `chat_jid*: String`, `count: u32?` (`25`, clamped `1..=100`) | `false / false / true / true` |
| `export_chat` | Export scrubbed/fenced chat history into structured `"markdown"`, `"jsonl"`, or `"txt"` | `chat_jid*: String`, `format: String?` (`"markdown"`), `after: ISO-8601?`, `before: ISO-8601?`, `max_messages: usize?` (`200`, max `5000`) | `true / false / true / false` |
| `reject_call` | Reject an incoming WhatsApp voice or video call over pure-Rust VoIP signaling (`voip-control`) | `call_id*: String`, `caller_jid*: String` | `false / false / true / true` |
| `archive_chat` | Archive or unarchive a WhatsApp chat | `chat_jid*: String`, `archived*: bool` | `false / false / true / true` |
| `pin_chat` | Pin or unpin a WhatsApp chat at the top of the list | `chat_jid*: String`, `pinned*: bool` | `false / false / true / true` |
| `mute_chat` | Mute or unmute notifications for a WhatsApp chat | `chat_jid*: String`, `muted*: bool`, `duration_seconds: u64?` | `false / false / true / true` |
| `lock_chat` | Mark or unmark a chat as locked/restricted | `chat_jid*: String`, `locked*: bool` | `false / false / true / true` |
| `star_message` | Star or unstar a WhatsApp message | `chat_jid*: String`, `message_id*: String`, `from_me: bool?` (`false`), `sender_jid: String?`, `starred*: bool` | `false / false / true / true` |
| `mark_chat_as_read` | Mark an entire WhatsApp chat as read or unread | `chat_jid*: String`, `read*: bool` | `false / false / true / true` |
| `delete_message_for_me` | Delete a message locally for yourself only | `chat_jid*: String`, `message_id*: String`, `from_me: bool?` (`false`), `sender_jid: String?` | `false / true / true / true` |
| `clear_chat` | Clear messages from a chat while keeping the conversation entry | `chat_jid*: String`, `delete_starred: bool?` (`false`), `delete_media: bool?` (`false`) | `false / true / false / true` |
| `delete_chat` | Delete an entire chat conversation | `chat_jid*: String`, `delete_media: bool?` (`false`) | `false / true / false / true` |
| `relink_session` | Reset stale `session.db*` Signal state in-process and start fresh QR pairing while preserving `messages.db` | `wait_seconds: u64?` (`15`, max `180`), `open_browser: bool?` (`true`) | `false / false / false / false` |
| `check_update` | Check GitHub Releases in the background and stage a SHA-256 verified update without restarting | `background: bool?` (`true`) | `true / false / true / true` |
| `apply_update` | Atomically swap in a staged verified update and trigger graceful restart only when `confirm_restart` is `true` | `confirm_restart: bool?` (`false`) | `false / false / false / false` |

### `groups` Toolset (14 Tools, Opt-In)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `get_group_info` | Get group metadata, description, admins, and participants | `group_jid*: String` | `true / false / true / false` |
| `create_group` | Create a new WhatsApp group with initial participants | `subject*: String`, `participants*: Vec<String>` | `false / false / false / true` |
| `update_group_subject` | Rename a WhatsApp group's subject/title | `group_jid*: String`, `subject*: String` | `false / false / true / true` |
| `update_group_description` | Update or clear a WhatsApp group's description | `group_jid*: String`, `description: String?` | `false / false / true / true` |
| `manage_group_participants` | Add, remove, promote, or demote group participants | `group_jid*: String`, `action*: String` (`"add"`, `"remove"`, `"promote"`, `"demote"`), `participants*: Vec<String>` | `false / true / false / true` |
| `get_group_invite_link` | Fetch or reset a group's invite link | `group_jid*: String`, `reset: bool?` (`false`) | `false / false / false / true` |
| `get_group_membership_requests` | List pending join requests for a group | `group_jid*: String` | `true / false / true / false` |
| `handle_group_membership_requests` | Approve or reject pending group membership requests | `group_jid*: String`, `action*: String` (`"approve"`, `"reject"`), `participants*: Vec<String>` | `false / false / true / true` |
| `update_group_settings` | Update group governance (`announce_only`, `locked_info`, `ephemeral_seconds`, `membership_approval`) | `group_jid*: String`, `announce_only: bool?`, `locked_info: bool?`, `ephemeral_seconds: u32?`, `membership_approval: bool?` | `false / false / true / true` |
| `join_group_by_invite` | Preview (`preview_only: true`) or join a group via invite code or `chat.whatsapp.com/...` URL | `invite*: String`, `preview_only: bool?` (`false`) | `false / false / false / true` |
| `leave_group` | Leave a WhatsApp group | `group_jid*: String` | `false / true / true / true` |
| `create_call_link` | Create a reusable official WhatsApp `"voice"` or `"video"` call link | `media: String?` (`"voice"`) | `false / false / false / true` |
| `list_communities` | List participating WhatsApp Communities and their linked subgroups | none | `true / false / true / false` |
| `manage_community` | Create/deactivate a Community or create/link/unlink subgroups | `action*: String` (`"create"`, `"create_subgroup"`, `"link_subgroups"`, `"unlink_subgroups"`, `"deactivate"`), `community_jid: String?`, `name: String?`, `description: String?`, `subgroup_jids: Vec<String>?`, `participants: Vec<String>?`, `remove_orphan_members: bool?` (`false`) | `false / true / false / true` |

### `contacts` Toolset (11 Tools, Opt-In)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `save_contact` | Save or update a contact in WhatsApp | `jid*: String`, `full_name: String?`, `first_name: String?` | `false / false / true / true` |
| `remove_contact` | Remove a contact from the WhatsApp address book | `jid*: String` | `false / true / true / true` |
| `check_numbers` | Check which phone numbers or JIDs (`1..=50`) are registered on WhatsApp | `phones*: Vec<String>` | `true / false / true / true` |
| `check_presence` | Check an individual contact's online presence or last seen timestamp (zero-oracle for locked chats, rejects groups/newsletters/broadcasts, respects `stealth_presence`) | `jid*: String`, `wait_seconds: u32?` (`3`, range `1..=5`) | `true / false / true / true` |
| `list_blocked_contacts` | List contacts currently in your personal blocklist | none | `true / false / true / false` |
| `set_contact_blocked` | Block or unblock a contact in your own blocklist | `jid*: String`, `blocked*: bool` | `false / true / true / true` |
| `get_profile_picture` | Fetch profile picture URL for a contact or group | `jid*: String`, `full_resolution: bool?` (`false`) | `true / false / true / false` |
| `update_profile` | Update your own WhatsApp display push name or status text | `push_name: String?`, `status_text: String?` | `false / false / true / true` |
| `list_newsletters` | List subscribed WhatsApp Channels / Newsletters | none | `true / false / true / false` |
| `manage_newsletter` | Join, leave, mute, or unmute a WhatsApp Channel / Newsletter | `newsletter_jid*: String`, `action*: String` (`"join"`, `"leave"`, `"mute"`, `"unmute"`) | `false / false / true / true` |
| `get_newsletter_messages` | Read recent posts from a WhatsApp Channel / Newsletter (scrubbed & nonce-fenced) | `newsletter_jid*: String`, `count: u32?` (`20`, clamped `1..=50`), `before_server_id: u64?` | `true / false / true / true` |

### `business` Toolset (6 Tools, Opt-In)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `get_business_catalog` | Browse a WhatsApp Business catalog | `jid*: String`, `limit: u32?` (`20`), `after: String?` | `true / false / true / false` |
| `get_business_collections` | Browse WhatsApp Business storefront collections | `jid*: String`, `limit: u32?` (`20`), `after: String?` | `true / false / true / false` |
| `get_business_order` | Fetch details for a WhatsApp Business order | `jid*: String`, `order_id*: String`, `token*: String` | `true / false / true / false` |
| `list_labels` | List WhatsApp Business chat labels and their assigned chat JIDs | none | `true / false / true / false` |
| `manage_label` | Create, update, or delete a WhatsApp Business label definition | `action*: String` (`"create"`, `"update"`, `"delete"`), `label_id: String?`, `name: String?`, `color: i32?` | `false / true / true / true` |
| `set_chat_labels` | Add or remove WhatsApp Business labels on a chat | `chat_jid*: String`, `action*: String` (`"add"`, `"remove"`), `label_ids*: Vec<String>` | `false / false / true / true` |

### `automation` Toolset (4 Tools, Opt-In)

| Tool | Purpose | Parameters (`*` = required) | Annotations (`RO / Des / Idem / Open`) |
| :--- | :--- | :--- | :--- |
| `schedule_message` | Persist an outbound text message in the SQLite scheduled outbox for future delivery (`send_at` or `delay_seconds`) | `recipient*: String`, `message*: String`, `send_at: ISO-8601?`, `delay_seconds: u64?`, `reply_to_message_id: String?`, `mentions: Vec<String>?` | `false / false / false / true` |
| `list_scheduled_messages` | List scheduled outbox entries filtered by status | `status: String?` (`"pending"`, `"sending"`, `"sent"`, `"cancelled"`, `"failed"`, `"all"`), `limit: usize?` (`25`, max `200`) | `true / false / true / false` |
| `cancel_scheduled_message` | Cancel a `pending` scheduled message by UUID | `id*: String` | `false / true / false / false` |
| `set_outbound_kill_switch` | Engage (`true`) or clear (`false`) the runtime outbound send kill-switch immediately | `enabled*: bool` | `false / false / true / false` |

---

## 2. CLI Subcommands

| Subcommand | Role | Exit Behavior |
| :--- | :--- | :--- |
| `whatsapp-mcp-rs daemon [OPTIONS]` | Starts the WhatsApp Web supervisor, HTTP control API, pairing/unlock endpoints, dual-scope `/mcp` Streamable HTTP transport, scheduled outbox worker, media retention cleaner, signed webhook dispatcher, and background release watcher | Runs until `SIGINT`/`SIGTERM` or terminal protocol state; removes `.api_url` on exit |
| `whatsapp-mcp-rs mcp [OPTIONS]` | Starts the `stdio` JSON-RPC MCP server; logs strictly to `stderr`; triggers read-only LID sync if `lid_mappings == 0` | Runs until stdin closes |
| `whatsapp-mcp-rs health [OPTIONS]` | Fetches `/api/health` and prints formatted JSON diagnostics (including `outbound_safety` and staged `update` status) | `0` on success, non-zero if unreachable |
| `whatsapp-mcp-rs presence <TARGET> [OPTIONS]` | Calls `POST /api/presence` to check an individual contact's online presence or last seen timestamp (`--wait-seconds` `1..=5`, default `3`) | `0` on success, non-zero on validation or connectivity error |
| `whatsapp-mcp-rs stats [OPTIONS]` | Fetches `/api/stats` (falls back to local `messages.db` if daemon is offline) and prints resource + per-tool telemetry table or `--json` | `0` on success |
| `whatsapp-mcp-rs browsers` | Detects installed desktop browsers (Chrome, Chromium, Brave, Edge, Firefox, Safari) | `0` |
| `whatsapp-mcp-rs set-lock-code [OPTIONS]` | Prompts with hidden terminal input to save a local PBKDF2-HMAC-SHA512 secret code for restricted/locked chats | `0` on success, non-zero on mismatch/empty |
| `whatsapp-mcp-rs unlock [OPTIONS]` | Temporarily unlocks restricted/locked chats on the running daemon via hidden terminal input (`--ttl-seconds` default `360`, clamped `180..=86400`) | `0` on success |
| `whatsapp-mcp-rs lock [OPTIONS]` | Immediately re-locks restricted/locked chats on the running daemon | `0` on success |
| `whatsapp-mcp-rs doctor [OPTIONS]` | Audits `store_dir` (`700`), `.api_token` (`600`), `.api_url`, SQLite WAL + LID count, `session.db` health (`wa_app_version`, `pending_e2ee_retries`), staged updates (`restart_pending`), daemon `/api/health`, installed browsers, `ffmpeg`, and `whisper` | `0` if 0 failures, `1` if any `[FAIL]` check |
| `whatsapp-mcp-rs vault export [OPTIONS]` | Exports `chats`, `messages`, `contacts`, and `lid_mappings` into an atomic `0600` `.wmv` bundle (schema `v1` SHA-256/HMAC or `--encrypt` schema `v2` PBKDF2 600k + AES-256-GCM) | `0` on success |
| `whatsapp-mcp-rs vault merge [OPTIONS]` | Verifies AEAD/HMAC/SHA-256 authenticity and idempotently merges a `.wmv` (`v1` or `v2`) bundle into local `messages.db` | `0` on success |

---

## 3. Configuration Reference and Precedence

Resolution order from highest to lowest priority:
1. Explicit CLI flag (`--api-url`, `--store-dir`, etc.)
2. Matching environment variable (`WA_MCP_API_URL`, `WA_MCP_STORE_DIR`, etc.)
3. Automatic store discovery files (`store/.api_url` written at bind time, `store/.api_token` auto-provisioned UUID v4)
4. Compiled default value

| Flag | Env Var | Subcommands | Default | Allowed Values / Notes |
| :--- | :--- | :--- | :--- | :--- |
| `--store-dir` | `WA_MCP_STORE_DIR` | `daemon`, `mcp`, `health`, `presence`, `stats`, `set-lock-code`, `unlock`, `lock`, `doctor`, `vault export`, `vault merge` | `./store` | Directory path (`0700` enforced on Unix) |
| `--api-bind` | `WA_MCP_API_BIND` | `daemon` | `127.0.0.1:18785` | Host and port for HTTP listener |
| `--strict-port` | `WA_MCP_STRICT_PORT` | `daemon` | `false` | Fail on `AddrInUse` instead of ephemeral `:0` fallback |
| `--allow-remote` | `WA_ALLOW_REMOTE` | `daemon` | `false` | Explicitly allow binding outside loopback (requires `--api-token` `>= 16` chars, and `--read-only-api-token` `>= 16` chars if set) |
| `--allowed-hosts` | `MCP_ALLOWED_HOSTS` | `daemon` | `localhost,127.0.0.1,::1` (+ bound host) | Comma-separated allowed `Host`/`Origin` entries (supports `*`) |
| `--api-url` | `WA_MCP_API_URL` | `mcp`, `health`, `presence`, `stats`, `unlock`, `lock`, `doctor` | Auto `.api_url` / `http://127.0.0.1:18785` | Base URL of daemon HTTP API |
| `--api-token` | `WA_MCP_API_TOKEN` | `daemon`, `mcp`, `health`, `presence`, `stats`, `unlock`, `lock`, `doctor` | `store/.api_token` | Primary full-access secret token |
| `--read-only-api-token` | `WA_MCP_READ_ONLY_API_TOKEN` | `daemon` | None | Secondary Bearer token restricted to read-only `/api/*` and read-only `/mcp` tools; must be non-empty, must differ from `--api-token` (constant-time check), and requires `>= 16` chars when `--allow-remote` or non-loopback `--api-bind` is used |
| `--enable-http-mcp` | `WA_ENABLE_HTTP_MCP` | `daemon` | `true` | Mounts `/mcp` Streamable HTTP MCP endpoint |
| `--toolsets` | `WA_MCP_TOOLSETS` | `daemon`, `mcp` | `default` | `default`, `lean` (`compact`), `all`, or comma-separated `core,messaging,media,admin,groups,contacts,business,automation` |
| `--read-only` | `WA_MCP_READ_ONLY` | `daemon`, `mcp` | `false` | Removes mutating tools (including `unlock_locked_chats`, `lock_locked_chats`, and `fetch_history`) and rejects HTTP writes |
| `--allow-recipients` | `WA_ALLOW_RECIPIENTS` | `daemon`, `mcp` | None | Comma-separated phone numbers or JIDs |
| `--allow-chats` | `WA_ALLOW_CHATS` | `daemon`, `mcp` | None | Comma-separated chat JIDs for read+write scoping |
| `--send-dirs` | `WA_SEND_DIRS` | `daemon`, `mcp` | None | Path-list (`:` on Unix, `;` on Windows) of canonical allowed directories |
| `--max-media-mb` | `WA_MAX_MEDIA_MB` | `daemon`, `mcp` | `64` | Maximum allowed file size in MiB for outbound uploads and inbound media downloads (`0` disables cap) |
| `--media-retention-days` | `WA_MEDIA_RETENTION_DAYS` | `daemon` | `0` | Automatically delete downloaded files under `store/media/` older than `N` days (`0` keeps forever) |
| `--confirm-send` | `WA_CONFIRM_SEND` | `daemon`, `mcp` | `false` | Enables two-step draft + `confirm_send` token flow with resolved `recipient_name` |
| `--no-scrub` | `WA_NO_SCRUB` | `daemon`, `mcp` | `false` | Disables inbound scrubbing and fencing (sets `UntrustedFenceMode::Off`) |
| `--untrusted-fence` | `WA_UNTRUSTED_FENCE` | `daemon`, `mcp` | `compat` | Prompt-injection fencing mode: `compat`, `strict`, or `off` |
| `--max-sends-per-minute` | `WA_MAX_SENDS_PER_MINUTE` | `daemon`, `mcp` | `30` | Sliding-window outbound rate limit per minute (`0` disables) |
| `--max-sends-per-day` | `WA_MAX_SENDS_PER_DAY` | `daemon`, `mcp` | `0` | Rolling 24-hour outbound send cap (`0` disables; refunded on failed/uncommitted sends) |
| `--kill-switch` | `WA_KILL_SWITCH` | `daemon`, `mcp` | `false` | Boot with the runtime outbound kill-switch engaged (pauses all outbound sends) |
| `--send-jitter-ms` | `WA_SEND_JITTER_MS` | `daemon`, `mcp` | `0` | Maximum CSPRNG human jitter delay (`max/2..=max` ms, min `1` ms) added before outbound sends (`0` disables) |
| `--dedup-window-secs` | `WA_DEDUP_WINDOW_SECS` | `daemon`, `mcp` | `30` | Duplicate-send cooldown window in seconds (`0` disables cooldown while keeping in-flight lock active) |
| `--auto-reject-calls` | `WA_AUTO_REJECT_CALLS` | `daemon` | `false` | Automatically reject incoming WhatsApp voice/video calls over VoIP signaling |
| `--online-presence` | `WA_ONLINE_PRESENCE` | `daemon` | `false` | Advertise online presence instead of stealth `unavailable` presence |
| `--auto-relink-on-logout` | `WA_AUTO_RELINK_ON_LOGOUT` | `daemon` | `false` | Enable 1-shot safe auto-relink on `LoggedOut` (conflicts with `--no-auto-relink`; preserves `messages.db` and `scheduled_messages`) |
| `--no-auto-relink` | `WA_NO_AUTO_RELINK` | `daemon` | `false` | Disable automatic relink on `LoggedOut` (conflicts with `--auto-relink-on-logout`) |
| `--qr-mode` | `WA_QR_MODE` | `daemon` | `web` | `web`, `terminal`, `none`, or `auto` (`auto` resolves to `web` with a GUI session and `none` headless) |
| `--browser` | `WA_BROWSER` | `daemon` | `auto` | `auto`, `chrome`, `chromium`, `brave`, `edge`, `firefox`, `safari`, `system` |
| `--browser-bin` (`--chrome-bin`) | `WA_BROWSER_BIN` | `daemon` | None | Explicit path to browser binary |
| `--pair-phone` | `WA_PAIR_PHONE` | `daemon` | None | Phone digits with country code (`>= 7` digits) |
| `--device-name` | `WA_DEVICE_NAME` | `daemon` | `whatsapp-mcp-rs (<OS>) [<4-char-host>]` | Device label shown in Linked Devices |
| `--device-tag` | `WA_DEVICE_TAG` | `daemon` | First 4 chars of hostname | Overrides `[tag]` suffix; pass `none` or `""` to omit |
| `--device-platform` | `WA_DEVICE_PLATFORM` | `daemon` | `desktop` | `desktop`, `chrome`, `firefox`, `safari`, `edge`, `opera`, `catalina` |
| `--wa-version` | `WA_VERSION` | `daemon` | Auto `sw.js` | `MAJOR.MINOR.PATCH` string |
| `--webhook-url` | `WA_WEBHOOK_URL` | `daemon` | None | HTTPS URL for signed outbound event webhooks (SSRF-guarded) |
| `--webhook-secret` | `WA_WEBHOOK_SECRET` | `daemon` | None | HMAC-SHA256 signing secret for `X-WA-Signature-256` |
| `--webhook-events` | `WA_WEBHOOK_EVENTS` | `daemon` | `message,connection` | Comma-separated event types (`message`, `connection`, `call`, or `*`) |
| `--webhook-include-content` | `WA_WEBHOOK_INCLUDE_CONTENT` | `daemon` | `false` | Opt-in: include message text body in `message` webhook payloads |
| *(env only)* | `WA_NO_UPDATE_CHECK` | `daemon` | `false` | Set `1`, `true`, or `yes` to disable the 6h background GitHub Release watcher |
| `--output` | none | `vault export` | *(required)* | Output `.wmv` file path (`0600` on Unix) |
| `--encrypt` | `WA_VAULT_ENCRYPT` | `vault export` | `false` | Encrypt `.wmv` payload with schema `v2` PBKDF2-HMAC-SHA256 (600k) + AES-256-GCM (requires passphrase) |
| `--input` | none | `vault merge` | *(required)* | Input `.wmv` file path (`v1` or `v2`) |
| `--passphrase` | `WA_VAULT_PASSPHRASE` | `vault export`, `vault merge` | None | Passphrase for AES-256-GCM (`--encrypt`) or HMAC-SHA256 (`v1`) authentication |
| `--wait-seconds` | none | `presence` | `3` | Active presence probe wait timeout in seconds (`1..=5`) |
| `--ttl-seconds` | none | `unlock` | `360` | Unlock TTL in seconds (clamped `180..=86400`) |
| `--window-hours` | none | `stats` | `24` | Clamped `1..=8760` hours |
| `--json` | none | `stats` | `false` | Emit raw `UsageSummary` JSON |

---

## 4. HTTP Control Plane, Webhooks, and Streamable HTTP `/mcp`

All HTTP routes pass through the global `enforce_host_origin_mw` (`AllowedHostsPolicy`), returning **`403 Forbidden`** when a `Host` or `Origin` header is not allowlisted. All `/api/*` and `/mcp` routes enforce `Authorization: Bearer <token>` (`401 Unauthorized` when missing or mismatched; `403 Forbidden` when `--read-only-api-token` calls a mutating route).

### Core, Safety, Session, Updater, and Rich Messaging Routes

| Method & Path | Purpose | Status Codes |
| :--- | :--- | :--- |
| `GET /api/health` | JSON `HealthResponse` (`protocol`, `store`, `update`, `outbound_safety`) | `200`, `401`, `403` |
| `GET /api/stats?window_hours=24` | JSON `UsageSummary` (`resources`, `store`, `by_tool`) | `200`, `401`, `403` |
| `POST /api/security/kill-switch` | Engage or clear runtime outbound kill-switch (`enabled: bool`) | `200`, `400`, `401`, `403` |
| `POST /api/auth/relink` | Trigger hot session relink (`wait_seconds`, `open_browser`; disabled in `--read-only`) | `200`, `400`, `401`, `403`, `502` |
| `POST /api/update/check` | Query or launch background release check (`background`) | `200`, `401`, `403`, `502` |
| `POST /api/update/apply` | Apply staged update and schedule graceful restart (`confirm_restart`; disabled in `--read-only`) | `200`, `400`, `401`, `403`, `502` |
| `GET /api/groups` | List participating `GroupInfo` records (respects `--allow-chats` and locked chats) | `200`, `401`, `403`, `502` |
| `POST /api/send` | Send text (`typing_seconds`, `reply_to_message_id`, `mentions`) or `media_path` (`as_document`, `view_once`) | `200`, `400`, `401`, `403`, `404`, `502` |
| `POST /api/send-audio` | Send Ogg Opus PTT voice note (`media_path`, `reply_to_message_id`, `view_once`) | `200`, `400`, `401`, `403`, `404`, `502` |
| `POST /api/send-sticker` | Send static, animated, or audio `.webp` sticker (`recipient`, `media_path`, `audio_path`, `reply_to_message_id`) | `200`, `400`, `401`, `403`, `404`, `502` |
| `POST /api/send-poll` | Create interactive poll (`recipient`, `question`, `options`, `selectable_count`) | `200`, `400`, `401`, `403`, `502` |
| `POST /api/send-location` | Send GPS map pin (`recipient`, `latitude`, `longitude`, `name`, `address`) | `200`, `400`, `401`, `403`, `502` |
| `POST /api/send-contact` | Send vCard 3.0 contact (`recipient`, `display_name`, `phone_number`, `organization`) | `200`, `400`, `401`, `403`, `502` |
| `POST /api/download` | Download media (`message_id`, `chat_jid`, `transcribe`) | `200`, `400`, `401`, `403`, `404`, `502` |
| `POST /api/react` | Send or remove reaction | `200`, `400`, `401`, `403`, `502` |
| `POST /api/edit` | Edit sent message text | `200`, `400`, `401`, `403`, `502` |
| `POST /api/delete` | Revoke message for everyone | `200`, `400`, `401`, `403`, `502` |
| `POST /api/forward` | Forward stored message | `200`, `400`, `401`, `403`, `404`, `502` |
| `POST /api/mark-read` | Mark message IDs as read | `200`, `400`, `401`, `403`, `502` |
| `POST /api/fetch-history` | Request history backfill from primary phone | `200`, `400`, `401`, `403`, `404`, `502` |

### Extended Domain Routes

| Category | Endpoints (`Authorization: Bearer <token>`) |
| :--- | :--- |
| **Chat & Message Organization** | `POST /api/chat/archive`, `POST /api/chat/pin`, `POST /api/chat/mute`, `POST /api/chat/lock`, `POST /api/chat/mark-read`, `POST /api/chat/clear`, `POST /api/chat/delete`, `POST /api/message/star`, `POST /api/message/delete-for-me` |
| **VoIP Calls & Call Links** | `POST /api/call/reject`, `POST /api/call/link` |
| **Statuses, Polls & Events** | `POST /api/status/text`, `POST /api/status/media`, `POST /api/status/revoke`, `POST /api/poll/vote`, `POST /api/poll/results`, `POST /api/event/create`, `POST /api/event/respond` |
| **Groups & Communities** | `POST /api/group/info`, `POST /api/group/create`, `POST /api/group/subject`, `POST /api/group/description`, `POST /api/group/participants`, `POST /api/group/invite-link`, `POST /api/group/requests`, `POST /api/group/requests/handle`, `POST /api/group/settings`, `POST /api/group/join`, `POST /api/group/leave`, `GET /api/communities`, `POST /api/community/manage` |
| **Contacts, Profile & Channels** | `POST /api/contact/save`, `POST /api/contact/remove`, `GET /api/contacts/blocked`, `POST /api/contact/block`, `POST /api/contacts/check-numbers`, `POST /api/presence`, `POST /api/profile/picture`, `POST /api/profile/update`, `GET /api/newsletters`, `POST /api/newsletter/manage`, `POST /api/newsletter/messages` |
| **Business & Labels** | `POST /api/business/catalog`, `POST /api/business/collections`, `POST /api/business/order`, `GET /api/labels`, `POST /api/label/manage`, `POST /api/chat/labels` |
| **Locked Chats API** | `GET /api/locked/status`, `POST /api/locked/request-unlock`, `POST /api/locked/verify`, `POST /api/locked/lock` |

### Pairing, Local UI, and Streamable HTTP `/mcp`

| Method & Path | Purpose | Status Codes |
| :--- | :--- | :--- |
| `POST / GET /mcp` | `rmcp` Streamable HTTP MCP transport (`Host`/`Origin` allowlist + dual-scope Bearer auth + `enforce_origin_validation`) | `200`, `401`, `403`, `421` |
| `GET /qr?token=...` | One-time HTML QR pairing view (`Cache-Control: no-store`, `X-Frame-Options: DENY`, auto `es`/`en` i18n, **Relink Session** control when expired) | `200`, `403`, `410` |
| `GET /qr/ws?token=...` | Exclusive WebSocket pairing stream (`SocketLease`) | `101`, `403`, `409`, `410` |
| `POST /qr/relink?token=...` | Consumes single-use `expired_relink_token` to reset session and return fresh `qr_url` (disabled in `--read-only`) | `200`, `403`, `410`, `502` |
| `GET / POST /unlock?token=...` | Zero-oracle local restricted-chat unlock view and PBKDF2 verifier (`no-store`, `DENY`, auto `es`/`en` i18n) | `200`, `400`, `403`, `429` |
| `GET /assets/logo.png` | Embedded brand logo PNG (`image/png`, `X-Content-Type-Options: nosniff`) | `200` |

### 4.1 Outbound Webhooks Contract

When `--webhook-url` (`WA_WEBHOOK_URL`) is configured, `WebhookDispatcher` delivers asynchronous JSON events over a bounded 256-entry queue with up to 3 retry attempts (`200 ms`, `600 ms`, `1800 ms` backoff), 10-second timeout, zero HTTP redirects, SSRF host/IP filtering, and DNS-pinned socket resolution (`reqwest::ClientBuilder::resolve`).

- **Subscribed event types (`--webhook-events`):** `message`, `connection`, `call` (default `message,connection`; `*` subscribes to all).
- **Privacy default:** `message` payloads omit message body text unless `--webhook-include-content` (`WA_WEBHOOK_INCLUDE_CONTENT=true`) is enabled.
- **JSON Envelope:** `{"delivery_id":"<uuid>","event":"message|connection|call","timestamp":<unix_secs>,"data":{...}}`
- **HTTP Headers:** `Content-Type: application/json`, `X-WA-Event`, `X-WA-Delivery-Id`, `X-WA-Timestamp`, and `X-WA-Signature-256: sha256=<64-hex>` (when `--webhook-secret` is set).
- **Signature formula & replay guard:** `HMAC-SHA256(secret, "{timestamp}." || raw_body)`, verifiable within a bounded clock-skew window via `verify_webhook_signature_with_tolerance`.

---

## 5. MCP `2026-07-28` Resources, Templates, Completions, and Prompts

- **Static Resources (`resources/list`, `resources/read`) & Live Subscriptions (`resources/subscribe`):**
  - `whatsapp://health`: live protocol status, `connected_jid`, `outbound_safety`, SQLite counts, and staged update state.
  - `whatsapp://chats/recent`: top 20 recent visible chats (honors `--allow-chats`, Unicode fencing, and locked-chat invisibility).
  - `whatsapp://chats/unread`: visible chats with unread messages or `marked_as_unread`.
  - `whatsapp://outbox/scheduled`: recent scheduled outbox items and delivery states.
  - `listen` polls store message/chat/outbox revisions and gateway connection state every `1500 ms`, pushing `notifications/resources/updated` only on real state changes.
- **Parameterized Resource Templates (`resources/templates/list`, `resources/read`):**
  - `whatsapp://chat/{jid}/messages`: latest 30 scrubbed/fenced messages for `{jid}` (percent-decoded, enforces `--allow-chats` and zero-oracle locked-chat invisibility).
  - `whatsapp://chat/{jid}/analytics`: live `ChatAnalytics` summary for `{jid}`.
- **Argument Completions (`completion/complete`):**
  - `jid` / `chat_jid`: fuzzy contact and visible-chat JID autocomplete (never leaks locked chats).
  - `group_jid`: participating visible `@g.us` group JID autocomplete.
  - `tone`: completes `concise`, `friendly`, `formal`, `casual`, `professional`, `empathetic`, `direct`.
- **Prompts (`prompts/list`, `prompts/get`):**
  - `unread_digest`
  - `chat_summary` (`chat_jid*`)
  - `draft_reply` (`chat_jid*`, optional `tone`)
  - `awaiting_replies` (optional `min_wait_minutes`)
  - `group_briefing` (`group_jid*`)
- **Automatic Staged-Update Notices (`restart_pending: true`):**
  - When a verified release is staged in `store/.updates/staged.json`, `ServerHandler::get_info` appends the update notice to `initialize` `instructions`.
  - Active MCP tool calls (excluding `get_health`, `check_update`, and `apply_update`) append a once-per-staged-version `ContentBlock::text` notice at the end of `content` while keeping `content[0]` pure JSON.
