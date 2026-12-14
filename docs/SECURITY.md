# Security Model and Threat Analysis

Connecting an AI assistant to a personal messaging channel creates a high-leverage trust boundary: untrusted external peers send arbitrary text into the context window of an agent capable of reading local history and invoking outbound or filesystem-backed tools. `whatsapp-mcp-rs` applies defense-in-depth controls across transport, filesystem, SQLite, and MCP schema boundaries.

## 1. Trust Boundaries

```mermaid
flowchart LR
    External["Untrusted External WhatsApp Peers"] -->|"Inbound messages, filenames, group subjects"| Protocol["Protocol Ingestion (whatsapp_native)"]
    Protocol --> Store["Private Store (0700 dir, 0600 SQLite WAL)"]
    Store -->|"Read tools + scrub_untrusted_text"| Policy["SecurityPolicy Enforcement"]
    Policy -->|"Annotated MCP Tools + Security Instructions"| Agent["AI Host / LLM Context"]
    Agent -->|"Tool Call (read / draft / mutate)"| Policy
    Policy -->|"Path Canonicalize + Denylist + Allowlists"| Gateway["Daemon Control Plane (Bearer Auth + Loopback)"]
    Policy -->|"Mutating Call Record"| Audit["audit.jsonl (0600 Append-Only)"]
```

## 2. Threat Matrix

| ID | Threat | Attack Vector | Implemented Control | Verification |
| :--- | :--- | :--- | :--- | :--- |
| **T1** | Indirect prompt injection via incoming messages | A remote contact sends hidden directional overrides (`U+202E`) or instructions telling the AI assistant to forward chats or execute outbound actions | `scrub_untrusted_text` strips bidi overrides (`U+200B..=U+200F`, `U+202A..=U+202E`, `U+2066..=U+2069`, `U+FEFF`) and unsafe ASCII controls while keeping accents and emojis; `ServerHandler::get_info` marks all tool payloads as untrusted third-party data; `--read-only` removes all write routes; `--confirm-send` forces two-step confirmation | `scrubs_bidi_and_preserves_spanish_accents`, `mcp_tool_invocations_read_sqlite_and_run_all_actions` |
| **T2** | Arbitrary local file exfiltration | Prompt injection tricks `send_file` or `send_audio_message` into uploading `session.db`, `.api_token`, `.env`, SSH keys, or symlink targets | `SecurityPolicy::check_send_file_allowed` resolves symlinks via `std::fs::canonicalize`, verifies regular-file type, enforces `--send-dirs` containment when configured, and unconditionally blocks `store_dir`, `.api_token`, `.api_url`, `.env*`, `id_rsa`, `id_ed25519`, `~/.ssh`, `~/.gnupg`, `~/.aws`, `~/.kube`, `~/.config/gcloud`, `~/.config/whatsapp-mcp-rs`, and `/etc/{shadow,gshadow,passwd}` | `blocks_store_dir_sensitive_files_and_enforces_send_dirs`, `mcp_tool_invocations_read_sqlite_and_run_all_actions` |
| **T3** | Unauthorized local API / MCP access or browser CSRF / DNS rebinding | Another local user process, browser tab, or DNS-rebinding page hits `http://127.0.0.1:18785/api/*`, `/mcp`, or `/qr` | Default bind is `127.0.0.1`; `store/` enforces `0700` and `.api_token`/`.api_url` enforce `0600`; `/api/*` and `/mcp` require `Authorization: Bearer <uuid>`; `/mcp` enforces loopback `Host` validation and `enforce_origin_validation()` rejecting cross-site `Origin` headers; `/qr` uses a one-time token, `Cache-Control: no-store`, `X-Frame-Options: DENY`, and a single `SocketLease` | `bearer_auth_and_streamable_http_mcp_endpoint_work`, `qr_page_and_ws_enforce_single_token_and_single_socket`, `creates_and_reuses_private_api_token` |
| **T4** | Residual plaintext after message revocation | A sender revokes sensitive content via delete-for-everyone, but old content stays searchable in `messages_fts` | `mark_message_deleted` clears `content = ''`, sets `is_deleted = 1`, and nulls all media columns (`media_type`, `filename`, `mime_type`, `direct_path`, `media_url`, `media_key`, `file_sha256`, `file_enc_sha256`, `file_length`); the `messages_au` trigger purges `messages_fts` atomically | `resolves_lid_mappings_and_tracks_reactions_edits_deletes` |
| **T5** | Unaudited outbound actions | Silent writes or deletes occur without local forensic traceability | `AuditLogger` appends structured JSONL records to `<store_dir>/audit.jsonl` (`0600`) on every mutating MCP and HTTP call, never logging secrets or tokens, with automatic 30-day pruning above 5 MB | `audit_logger_writes_private_jsonl_and_collects_stats` |
| **T6** | Over-privileged agent blast radius | Assistant accesses unrelated chats or exposes destructive admin tools when only basic search is needed | `--toolsets` defaults to `core,messaging,media,admin` while keeping `groups`, `contacts`, and `business` opt-in; `--allow-chats` filters reads and blocks unauthorized JIDs; `--allow-recipients` restricts write targets; every tool publishes official MCP `ToolAnnotations` | `exposes_all_registered_tools_and_annotations_and_respects_filters`, `enforces_read_only_and_allowlist_policy` |
| **T7** | Restricted/locked chat leakage, existence oracle, or secret-code exposure to the LLM | AI reads hidden Chat Lock conversations in normal searches, probes whether hidden chats or a secret code exist, or prompts the user to type their secret code in the LLM chat or save it in the browser password manager | Every SQLite read path (`list_chats`, `get_chat`, `get_direct_chat_by_contact`, `get_contact_chats`, `list_messages`, `get_last_interaction`, `get_message_context`, `search_contacts`, `list_calls`, `list_statuses`, `list_groups`, `download_media`, `fetch_history`) hides `is_locked = 1` chats (including LID/PN aliases) with zero leakage until unlocked; `/unlock` is exposed uniformly to all users with zero-oracle plausible deniability (when unconfigured, runs constant-time dummy PBKDF2-HMAC-SHA512 and applies the identical 5-attempt / 60s lockout without revealing whether hidden chats or a code exist), never uses `<form>` or `type="password"` (preventing browser password-save prompts), and verifies in constant time against PBKDF2-HMAC-SHA512/384 (`ChatLockSettings` or `set-lock-code`) with automatic in-memory TTL expiry (6-9 min quick presets, 3-15 min custom) | `chat_state_unread_archived_pinned_starred_and_locked_invisibility`, `browser_and_cli_locked_chat_unlock_enforces_token_and_pbkdf2_secret`, `hub_enforces_lockout_and_unlock_lock_lifecycle`, `extended_api_enforces_auth_read_only_locked_chat_and_clean_unlock_error` |

## 3. Two-Step Confirmation Flow (`--confirm-send`)

When `--confirm-send` (`WA_CONFIRM_SEND=true`) is enabled, outbound and destructive MCP tools (`send_message`, `send_file`, `send_audio_message`, `send_poll`, `send_location`, `send_contact`, `forward_message`, `delete_message`, `clear_chat`, `delete_chat`) stage actions in `PendingSendStore` instead of executing immediately:

```mermaid
sequenceDiagram
    participant Client as MCP Client / Host
    participant Server as WhatsAppMcpServer
    participant Store as PendingSendStore
    participant Audit as AuditLogger
    participant Gateway as WhatsAppGateway

    Client->>Server: send_message(recipient, message)
    Server->>Server: Validate write policy and file sandbox
    Server->>Store: stage(action, recipient, preview)
    Store-->>Server: DraftConfirmation (token, TTL 300s, max 64 entries)
    Server->>Audit: log(outcome = "staged")
    Server-->>Client: status = "confirmation_required", confirm_token
    Client->>Server: confirm_send(confirm_token)
    Server->>Store: take(confirm_token) [single-use atomic pop]
    Server->>Server: Re-validate write policy and check_send_file_allowed
    Server->>Gateway: Execute real dispatch
    Gateway-->>Server: SendResult / ActionResult
    Server->>Audit: log(outcome = "ok")
    Server-->>Client: Final execution result
```

Staged drafts expire after **300 seconds**, cap at **64 concurrent pending entries** (evicting the oldest entry if full), and are consumed atomically on the first `confirm_send` call.

## 4. Audit Log Specification

Mutating invocations append one JSON object per line to `<store_dir>/audit.jsonl` (`0600` file mode on Unix):

```json
{"ts":"2026-12-06T04:15:00.123456Z","actor":"mcp-stdio","tool":"send_message","target":"15550002222@s.whatsapp.net","outcome":"staged","latency_ms":0.42}
```

| Field | Type | Values and Invariants |
| :--- | :--- | :--- |
| `ts` | RFC 3339 UTC timestamp | Recorded when tool completes or is staged |
| `actor` | String | `mcp-stdio`, `mcp-http`, or `http-api` |
| `tool` | String | Invoked tool or HTTP action name |
| `target` | Optional String | Recipient or chat JID when applicable; omitted if `None` |
| `outcome` | String | `ok`, `staged`, or `error` |
| `latency_ms` | Float | Rounded to two decimal places |
| `detail` | Optional String | Safe operational message on failure; bearer tokens and poll secrets are never written |

On daemon startup, `AuditLogger::prune_old_entries(30, false)` trims entries older than 30 days whenever `audit.jsonl` exceeds 5 MB via atomic `.jsonl.tmp` replacement preserving `0600` permissions.

## 5. Recommended Security Profiles

### Profile A: Strict Read-Only Analyst (Zero Outbound Risk)

Removes all write tools from `tools/list` and blocks `/api/send*` writes at both daemon and MCP levels:

```bash
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store --read-only --toolsets core
```

### Profile B: Scoped Assistant (Allowlisted Chats, Sandboxed Uploads, Draft Confirmation)

Restricts reading and writing to explicit JIDs, limits file uploads to a shared folder, and requires single-use draft confirmation:

```bash
whatsapp-mcp-rs mcp \
  --store-dir ~/.config/whatsapp-mcp-rs/store \
  --allow-chats 15550002222@s.whatsapp.net,12036301000000@g.us \
  --send-dirs ~/Documents/share \
  --confirm-send
```

### Profile C: Interactive Local Session (Default Balanced Hardening)

Uses default loopback binding (`127.0.0.1:18785` + `.api_url` autodiscovery), `0700`/`0600` permissions, Bearer auth on `/api/*` and `/mcp`, unconditional credential/store upload blocking, Unicode scrubbing, and full audit logging:

```bash
whatsapp-mcp-rs daemon --store-dir ~/.config/whatsapp-mcp-rs/store
whatsapp-mcp-rs mcp --store-dir ~/.config/whatsapp-mcp-rs/store
```
