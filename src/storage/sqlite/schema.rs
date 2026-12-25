use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension};

use super::SqliteMessageStore;
use crate::error::AppResult;

impl SqliteMessageStore {
    pub(super) fn init_schema(conn: &Connection) -> AppResult<()> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS chats (
                jid TEXT PRIMARY KEY,
                name TEXT,
                is_group INTEGER NOT NULL DEFAULT 0,
                last_message_time INTEGER,
                updated_at INTEGER NOT NULL,
                unread_count INTEGER NOT NULL DEFAULT 0,
                marked_as_unread INTEGER NOT NULL DEFAULT 0,
                is_archived INTEGER NOT NULL DEFAULT 0,
                is_pinned INTEGER NOT NULL DEFAULT 0,
                mute_until INTEGER,
                is_locked INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS contacts (
                jid TEXT PRIMARY KEY,
                phone TEXT NOT NULL,
                push_name TEXT,
                full_name TEXT,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS messages (
                id TEXT NOT NULL,
                chat_jid TEXT NOT NULL,
                sender TEXT NOT NULL,
                content TEXT NOT NULL DEFAULT '',
                timestamp INTEGER NOT NULL,
                is_from_me INTEGER NOT NULL DEFAULT 0,
                media_type TEXT,
                filename TEXT,
                mime_type TEXT,
                quoted_message_id TEXT,
                is_edited INTEGER NOT NULL DEFAULT 0,
                is_deleted INTEGER NOT NULL DEFAULT 0,
                is_forwarded INTEGER NOT NULL DEFAULT 0,
                is_starred INTEGER NOT NULL DEFAULT 0,
                direct_path TEXT,
                media_url TEXT,
                media_key BLOB,
                file_sha256 BLOB,
                file_enc_sha256 BLOB,
                file_length INTEGER,
                sticker_audio_json TEXT,
                PRIMARY KEY (id, chat_jid)
            );

            CREATE TABLE IF NOT EXISTS lid_mappings (
                lid TEXT PRIMARY KEY,
                pn_jid TEXT NOT NULL,
                phone TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS reactions (
                message_id TEXT NOT NULL,
                chat_jid TEXT NOT NULL,
                sender TEXT NOT NULL,
                emoji TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                PRIMARY KEY (message_id, chat_jid, sender)
            );

            CREATE TABLE IF NOT EXISTS tool_usage (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts INTEGER NOT NULL,
                source TEXT NOT NULL,
                tool TEXT NOT NULL,
                latency_ms REAL NOT NULL,
                response_bytes INTEGER NOT NULL,
                est_tokens INTEGER NOT NULL,
                success INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS calls (
                call_id TEXT PRIMARY KEY,
                caller_jid TEXT NOT NULL,
                group_jid TEXT,
                is_video INTEGER NOT NULL DEFAULT 0,
                is_group INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                timestamp INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS app_metadata (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS polls (
                message_id TEXT NOT NULL,
                chat_jid TEXT NOT NULL,
                creator_jid TEXT NOT NULL,
                question TEXT NOT NULL,
                options_json TEXT NOT NULL,
                message_secret BLOB NOT NULL,
                selectable_count INTEGER NOT NULL DEFAULT 1,
                timestamp INTEGER NOT NULL,
                PRIMARY KEY (message_id, chat_jid)
            );

            CREATE TABLE IF NOT EXISTS poll_votes (
                poll_message_id TEXT NOT NULL,
                chat_jid TEXT NOT NULL,
                voter_jid TEXT NOT NULL,
                enc_payload BLOB NOT NULL,
                enc_iv BLOB NOT NULL,
                timestamp INTEGER NOT NULL,
                PRIMARY KEY (poll_message_id, chat_jid, voter_jid)
            );

            CREATE TABLE IF NOT EXISTS events (
                message_id TEXT NOT NULL,
                chat_jid TEXT NOT NULL,
                creator_jid TEXT NOT NULL,
                name TEXT NOT NULL,
                message_secret BLOB NOT NULL,
                timestamp INTEGER NOT NULL,
                PRIMARY KEY (message_id, chat_jid)
            );

            CREATE TABLE IF NOT EXISTS scheduled_messages (
                id TEXT PRIMARY KEY,
                recipient TEXT NOT NULL,
                recipient_name TEXT,
                message TEXT NOT NULL,
                reply_to_message_id TEXT,
                mentions_json TEXT NOT NULL DEFAULT '[]',
                send_at INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                attempts INTEGER NOT NULL DEFAULT 0,
                sent_message_id TEXT,
                last_error TEXT,
                updated_at INTEGER NOT NULL
            );
            "#,
        )?;

        Self::migrate_chats_columns(conn)?;
        Self::migrate_messages_columns(conn)?;

        conn.execute_batch(
            r#"
            CREATE INDEX IF NOT EXISTS idx_messages_chat_ts ON messages(chat_jid, timestamp DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_ts ON messages(timestamp DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_sender_ts ON messages(sender, timestamp DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_media_ts ON messages(media_type, timestamp DESC) WHERE media_type IS NOT NULL;
            CREATE INDEX IF NOT EXISTS idx_chats_last_time ON chats(last_message_time DESC);
            CREATE INDEX IF NOT EXISTS idx_contacts_phone ON contacts(phone);
            CREATE INDEX IF NOT EXISTS idx_lid_pn ON lid_mappings(pn_jid);
            CREATE INDEX IF NOT EXISTS idx_reactions_msg ON reactions(chat_jid, message_id);
            CREATE INDEX IF NOT EXISTS idx_tool_usage_ts ON tool_usage(ts DESC);
            CREATE INDEX IF NOT EXISTS idx_tool_usage_tool ON tool_usage(tool);
            CREATE INDEX IF NOT EXISTS idx_calls_ts ON calls(timestamp DESC);
            CREATE INDEX IF NOT EXISTS idx_scheduled_status_due ON scheduled_messages(status, send_at ASC);
            "#,
        )?;

        Self::ensure_messages_fts(conn)?;
        Ok(())
    }

    fn ensure_messages_fts(conn: &Connection) -> AppResult<()> {
        let existing_ddl: Option<String> = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'messages_fts'",
                [],
                |row| row.get(0),
            )
            .optional()?;

        let needs_migration = existing_ddl
            .as_deref()
            .is_some_and(|ddl| !ddl.to_ascii_lowercase().contains("filename"));
        let was_missing = existing_ddl.is_none();

        if needs_migration {
            conn.execute_batch(
                r#"
                DROP TRIGGER IF EXISTS messages_ai;
                DROP TRIGGER IF EXISTS messages_ad;
                DROP TRIGGER IF EXISTS messages_au;
                DROP TABLE IF EXISTS messages_fts;
                "#,
            )?;
        }

        conn.execute_batch(
            r#"
            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                content,
                filename,
                content='messages',
                content_rowid='rowid',
                tokenize='unicode61 remove_diacritics 2'
            );

            CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
                INSERT INTO messages_fts(rowid, content, filename)
                VALUES (new.rowid, new.content, new.filename);
            END;

            CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
                INSERT INTO messages_fts(messages_fts, rowid, content, filename)
                VALUES ('delete', old.rowid, old.content, old.filename);
            END;

            CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE ON messages BEGIN
                INSERT INTO messages_fts(messages_fts, rowid, content, filename)
                VALUES ('delete', old.rowid, old.content, old.filename);
                INSERT INTO messages_fts(rowid, content, filename)
                VALUES (new.rowid, new.content, new.filename);
            END;
            "#,
        )?;

        if needs_migration || was_missing {
            let has_rows: bool =
                conn.query_row("SELECT EXISTS(SELECT 1 FROM messages LIMIT 1)", [], |row| {
                    row.get(0)
                })?;
            if has_rows {
                conn.execute(
                    "INSERT INTO messages_fts(messages_fts) VALUES ('rebuild')",
                    [],
                )?;
            }
        }
        Ok(())
    }

    fn migrate_chats_columns(conn: &Connection) -> AppResult<()> {
        let mut stmt = conn.prepare("PRAGMA table_info(chats)")?;
        let cols: HashSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<HashSet<_>, _>>()?;

        let additions = [
            (
                "unread_count",
                "ALTER TABLE chats ADD COLUMN unread_count INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "marked_as_unread",
                "ALTER TABLE chats ADD COLUMN marked_as_unread INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "is_archived",
                "ALTER TABLE chats ADD COLUMN is_archived INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "is_pinned",
                "ALTER TABLE chats ADD COLUMN is_pinned INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "mute_until",
                "ALTER TABLE chats ADD COLUMN mute_until INTEGER",
            ),
            (
                "is_locked",
                "ALTER TABLE chats ADD COLUMN is_locked INTEGER NOT NULL DEFAULT 0",
            ),
        ];

        for (col, ddl) in additions {
            if !cols.contains(col) {
                conn.execute(ddl, [])?;
            }
        }
        Ok(())
    }

    fn migrate_messages_columns(conn: &Connection) -> AppResult<()> {
        let mut stmt = conn.prepare("PRAGMA table_info(messages)")?;
        let cols: HashSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<HashSet<_>, _>>()?;

        let additions = [
            (
                "quoted_message_id",
                "ALTER TABLE messages ADD COLUMN quoted_message_id TEXT",
            ),
            (
                "is_edited",
                "ALTER TABLE messages ADD COLUMN is_edited INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "is_deleted",
                "ALTER TABLE messages ADD COLUMN is_deleted INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "is_forwarded",
                "ALTER TABLE messages ADD COLUMN is_forwarded INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "is_starred",
                "ALTER TABLE messages ADD COLUMN is_starred INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "sticker_audio_json",
                "ALTER TABLE messages ADD COLUMN sticker_audio_json TEXT",
            ),
        ];

        for (col, ddl) in additions {
            if !cols.contains(col) {
                conn.execute(ddl, [])?;
            }
        }
        Ok(())
    }
}
