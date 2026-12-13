# Changelog

All notable changes to `whatsapp-mcp-rs` are documented in this file.

## [0.4.0] - 2026-12-13

### Added
- **Multi-browser support**: automatic detection and selection across Chrome, Chromium, Brave, Edge, Firefox, Safari, and OS system opener via `whatsapp-mcp-rs browsers`, `--browser` (`WA_BROWSER`), and `--browser-bin` (`WA_BROWSER_BIN`), shared by QR pairing and locked-chat unlocking.
- **Real chat state tracking**: SQLite migration and live sync for `unread_count`, `marked_as_unread`, `is_archived`, `is_pinned`, `mute_until`, `is_locked`, and message `is_starred` across `HistorySync`, own read receipts (`ReadSelf`/`PlayedSelf`), `MarkChatAsReadUpdate`, `ArchiveUpdate`, `PinUpdate`, `MuteUpdate`, `LockChatUpdate`, `StarUpdate`, `ClearChatUpdate`, `DeleteChatUpdate`, and `DeleteMessageForMeUpdate`.
- **Chat list and message filters**: `unread_only`, `include_archived`, `archived_only`, and `locked_only` in `list_chats`, plus `starred_only` in `list_messages`.
- **Restricted/locked chats with zero-oracle plausible deniability (T7)**: locked chats and their LID/PN aliases remain 100% invisible across all MCP read paths until temporarily unlocked out-of-band via the universal local browser locker (`/unlock` with one-time token, `no-store`, `DENY`, automatic `es`/`en` i18n, password-manager-proof input without `<form>` or `type="password"`, secret-code visibility toggle, default 6 min visibility, quick badges `6 / 7 / 8 / 9 min`, custom `3-15 min` progress slider, constant-time dummy PBKDF2 when unconfigured, and live 60s lockout countdown after 5 failed attempts) or hidden-echo CLI (`whatsapp-mcp-rs set-lock-code`, `unlock`, `lock`), exposed to AI hosts via `unlock_locked_chats` and `lock_locked_chats`.
- **Chat and message organization tools**: `archive_chat`, `pin_chat`, `mute_chat`, `lock_chat`, `star_message`, `mark_chat_as_read`, `delete_message_for_me`, `clear_chat`, and `delete_chat`.
- **Call history and Status/Story tools**: local persistence of `IncomingCall`, `MissedCall`, and `CallEndedElsewhere` exposed via `list_calls`, plus `list_statuses`, `post_status`, and `revoke_status`.
- **Interactive polls and events**: `vote_poll`, `get_poll_results` (HKDF/AES-GCM vote decryption and tally), `create_event`, and `respond_event`.
- **Rich messaging, FTS5 extraction, and vision support**: added `send_location` and `send_contact` (vCard 3.0) with `--confirm-send` support, FTS5 indexing for incoming contact cards, locations, live locations, and calendar events, automatic MIME-derived file extensions in `download_media`, and `inline_image: true` returning native MCP `ContentBlock::Image` payloads (up to 5 MB) for multimodal AI hosts.
- **MCP Resources and Prompts**: enabled full `resources` (`whatsapp://health`, `whatsapp://chats/recent`, `whatsapp://chats/unread`) and `prompts` (`unread_digest`, `chat_summary`, `draft_reply`) capabilities honoring `--allow-chats`, Unicode scrubbing, and locked-chat invisibility.
- **Anti-ban outbound rate limiting**: configurable sliding-window cap via `--max-sends-per-minute` / `WA_MAX_SENDS_PER_MINUTE` (default 30/min, `0` disables).
- **Opt-in advanced toolsets**: `--toolsets` now defaults to `default` (`core,messaging,media,admin`), with opt-in `groups` (8 tools), `contacts` (8 tools), and `business` (3 tools) or `all` (63 tools total).
- **Prebuilt releases and packaging**: `.github/workflows/release.yml` builds and publishes compressed binaries and SHA-256 checksums for Linux (`x86_64`, `aarch64`), macOS (Apple Silicon, Intel), Windows (`x86_64-pc-windows-msvc`), and Ubuntu/Debian `.deb` packages (`amd64`, `arm64`, with `systemd --user` unit via `packaging/deb/build-deb.sh`), alongside `install.sh` and a non-root `Dockerfile`.

### Changed
- `README.md`, `docs/SECURITY.md` (`T7`), `docs/ARCHITECTURE.md` (`ADR-006`), and `docs/REFERENCE.md` updated to reflect `v0.4.0`.

## [0.3.0] - 2026-12-06

### Added
- Native Rust WhatsApp multi-device daemon and MCP server (`stdio` and Streamable HTTP `/mcp`) built on `whatsapp-rust 0.8` and `rmcp 3.12`.
- Embedded SQLite WAL + FTS5 full-text search with Spanish diacritic folding and read-only `@lid <-> @s.whatsapp.net` synchronization.
- Defense-in-depth security controls (`T1` through `T6`), Bearer auth, loopback bind with ephemeral fallback, `--read-only`, `--allow-chats`, `--send-dirs`, `--confirm-send`, `audit.jsonl`, `stats`, and `doctor`.
