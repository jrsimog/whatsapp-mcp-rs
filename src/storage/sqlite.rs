use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, TimeZone, Utc};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, params, params_from_iter, types::Value,
};

use crate::domain::jid::{extract_phone, is_group_jid, normalize_recipient};
use crate::domain::models::{
    CallRecord, ChatListQuery, ChatSortBy, ChatSummary, ContactRecord, MessageContext,
    MessageQuery, MessageRecord, ReactionRecord, StatusUpdateRecord, StoreStats,
};
use crate::domain::security::{enforce_private_dir, enforce_private_file};
use crate::domain::telemetry::{
    ToolUsageStat, UsageSummary, collect_process_stats, percentile_sorted,
};
use crate::error::{AppError, AppResult};

/// Stored poll creation metadata (including 32-byte message secret for voting and vote decryption).
#[derive(Debug, Clone)]
pub struct StoredPoll {
    pub message_id: String,
    pub chat_jid: String,
    pub creator_jid: String,
    pub question: String,
    pub options: Vec<String>,
    pub message_secret: Vec<u8>,
    pub selectable_count: u32,
    pub timestamp: DateTime<Utc>,
}

/// Stored encrypted poll vote ready for HKDF/AES-GCM decryption.
#[derive(Debug, Clone)]
pub struct StoredPollVote {
    pub poll_message_id: String,
    pub chat_jid: String,
    pub voter_jid: String,
    pub enc_payload: Vec<u8>,
    pub enc_iv: Vec<u8>,
    pub timestamp: DateTime<Utc>,
}

/// Stored WhatsApp event creation metadata (including 32-byte message secret for RSVPs).
#[derive(Debug, Clone)]
pub struct StoredEvent {
    pub message_id: String,
    pub chat_jid: String,
    pub creator_jid: String,
    pub name: String,
    pub message_secret: Vec<u8>,
    pub timestamp: DateTime<Utc>,
}

/// Partial update for WhatsApp chat state metadata (unread, archived, pinned, muted, locked).
#[derive(Debug, Clone, Default)]
pub struct ChatStatePatch {
    pub unread_count: Option<u32>,
    pub marked_as_unread: Option<bool>,
    pub is_archived: Option<bool>,
    pub is_pinned: Option<bool>,
    pub mute_until: Option<Option<i64>>,
    pub is_locked: Option<bool>,
}

/// Input record for inserting or updating a chat row.
#[derive(Debug, Clone)]
pub struct UpsertChat<'a> {
    pub jid: &'a str,
    pub name: Option<&'a str>,
    pub last_message_time: Option<DateTime<Utc>>,
}

/// Input record for inserting or updating a contact row.
#[derive(Debug, Clone)]
pub struct UpsertContact<'a> {
    pub jid: &'a str,
    pub phone: &'a str,
    pub push_name: Option<&'a str>,
    pub full_name: Option<&'a str>,
}

/// Input record for inserting or updating a message row (also updates FTS5 via triggers).
#[derive(Debug, Clone)]
pub struct UpsertMessage {
    pub id: String,
    pub chat_jid: String,
    pub chat_name: Option<String>,
    pub sender: String,
    pub content: String,
    pub timestamp: DateTime<Utc>,
    pub is_from_me: bool,
    pub media_type: Option<String>,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub quoted_message_id: Option<String>,
    pub is_edited: bool,
    pub is_deleted: bool,
    pub is_forwarded: bool,
    pub direct_path: Option<String>,
    pub media_url: Option<String>,
    pub media_key: Option<Vec<u8>>,
    pub file_sha256: Option<Vec<u8>>,
    pub file_enc_sha256: Option<Vec<u8>>,
    pub file_length: Option<u64>,
}

/// High-performance SQLite WAL store with FTS5 indexing, LID resolution, and reactions.
#[derive(Clone)]
pub struct SqliteMessageStore {
    conn: Arc<Mutex<Connection>>,
}

const BASE_MESSAGE_SELECT: &str = r#"
SELECT
    m.id,
    m.chat_jid,
    COALESCE(lm_sender.pn_jid, m.sender) AS resolved_sender,
    COALESCE(
        NULLIF(ct.full_name, ''),
        NULLIF(ct_pn.full_name, ''),
        NULLIF(ct.push_name, ''),
        NULLIF(ct_pn.push_name, ''),
        (SELECT COALESCE(NULLIF(ct2.full_name, ''), NULLIF(ct2.push_name, ''))
         FROM lid_mappings lm_s2
         JOIN contacts ct2 ON ct2.jid = lm_s2.lid
         WHERE lm_s2.pn_jid = m.sender
           AND (COALESCE(ct2.full_name, '') <> '' OR COALESCE(ct2.push_name, '') <> '')
         LIMIT 1),
        NULLIF(sc.name, '')
    ) AS sender_name,
    CASE
        WHEN c.is_group = 1 THEN NULLIF(c.name, '')
        ELSE COALESCE(
            NULLIF(c_ct.full_name, ''),
            NULLIF(c_pn_ct.full_name, ''),
            NULLIF(c_ct.push_name, ''),
            NULLIF(c_pn_ct.push_name, ''),
            (SELECT COALESCE(NULLIF(ct3.full_name, ''), NULLIF(ct3.push_name, ''))
             FROM lid_mappings lm_c2
             JOIN contacts ct3 ON ct3.jid = lm_c2.lid
             WHERE lm_c2.pn_jid = m.chat_jid
               AND (COALESCE(ct3.full_name, '') <> '' OR COALESCE(ct3.push_name, '') <> '')
             LIMIT 1),
            NULLIF(c.name, ''),
            NULLIF(c_pn.name, '')
        )
    END AS chat_name,
    m.content,
    m.timestamp,
    m.is_from_me,
    m.media_type,
    m.filename,
    m.mime_type,
    m.quoted_message_id,
    m.is_edited,
    m.is_deleted,
    m.is_forwarded,
    m.is_starred,
    m.direct_path,
    m.media_url,
    m.media_key,
    m.file_sha256,
    m.file_enc_sha256,
    m.file_length
FROM messages m
LEFT JOIN lid_mappings lm_sender ON m.sender = lm_sender.lid
LEFT JOIN lid_mappings lm_chat ON m.chat_jid = lm_chat.lid
LEFT JOIN chats c ON m.chat_jid = c.jid
LEFT JOIN chats c_pn ON lm_chat.pn_jid = c_pn.jid
LEFT JOIN contacts ct ON m.sender = ct.jid
LEFT JOIN contacts ct_pn ON lm_sender.pn_jid = ct_pn.jid
LEFT JOIN contacts c_ct ON m.chat_jid = c_ct.jid
LEFT JOIN contacts c_pn_ct ON lm_chat.pn_jid = c_pn_ct.jid
LEFT JOIN chats sc ON COALESCE(lm_sender.pn_jid, m.sender) = sc.jid
"#;

const CHAT_DISPLAY_NAME_EXPR: &str = r#"
CASE
    WHEN c.is_group = 1 THEN NULLIF(c.name, '')
    ELSE COALESCE(
        NULLIF(ct_direct.full_name, ''),
        NULLIF(ct.full_name, ''),
        NULLIF(ct_direct.push_name, ''),
        NULLIF(ct.push_name, ''),
        (SELECT COALESCE(NULLIF(ct2.full_name, ''), NULLIF(ct2.push_name, ''))
         FROM lid_mappings lm2
         JOIN contacts ct2 ON ct2.jid = lm2.lid
         WHERE lm2.pn_jid = c.jid
           AND (COALESCE(ct2.full_name, '') <> '' OR COALESCE(ct2.push_name, '') <> '')
         LIMIT 1),
        NULLIF(c.name, ''),
        NULLIF(cp.name, '')
    )
END
"#;

const CHAT_STATE_SELECT_COLS: &str =
    "c.unread_count, c.marked_as_unread, c.is_archived, c.is_pinned, c.mute_until, c.is_locked";

const CHAT_NOT_LOCKED_PREDICATE: &str = r#"(
    COALESCE(c.is_locked, 0) = 0
    AND COALESCE(cp.is_locked, 0) = 0
    AND NOT EXISTS (
        SELECT 1
        FROM lid_mappings lm_lk
        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
        WHERE lm_lk.pn_jid = c.jid AND c_lk.is_locked = 1
    )
)"#;

const MSG_NOT_LOCKED_PREDICATE: &str = r#"(
    COALESCE(c.is_locked, 0) = 0
    AND COALESCE(c_pn.is_locked, 0) = 0
    AND NOT EXISTS (
        SELECT 1
        FROM lid_mappings lm_lk
        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
        WHERE lm_lk.pn_jid = m.chat_jid AND c_lk.is_locked = 1
    )
)"#;

impl SqliteMessageStore {
    /// Opens (or creates) a WAL-enabled SQLite database at `path` with strict `0700`/`0600` perms.
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            enforce_private_dir(parent)?;
        }

        let conn = Connection::open(path)?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            PRAGMA cache_size = -16000;
            "#,
        )?;

        Self::init_schema(&conn)?;
        enforce_private_file(path)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn init_schema(conn: &Connection) -> AppResult<()> {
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
            "#,
        )?;

        Self::migrate_chats_columns(conn)?;
        Self::migrate_messages_columns(conn)?;

        conn.execute_batch(
            r#"
            CREATE INDEX IF NOT EXISTS idx_messages_chat_ts ON messages(chat_jid, timestamp DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_ts ON messages(timestamp DESC);
            CREATE INDEX IF NOT EXISTS idx_messages_sender_ts ON messages(sender, timestamp DESC);
            CREATE INDEX IF NOT EXISTS idx_chats_last_time ON chats(last_message_time DESC);
            CREATE INDEX IF NOT EXISTS idx_contacts_phone ON contacts(phone);
            CREATE INDEX IF NOT EXISTS idx_lid_pn ON lid_mappings(pn_jid);
            CREATE INDEX IF NOT EXISTS idx_reactions_msg ON reactions(chat_jid, message_id);
            CREATE INDEX IF NOT EXISTS idx_tool_usage_ts ON tool_usage(ts DESC);
            CREATE INDEX IF NOT EXISTS idx_tool_usage_tool ON tool_usage(tool);
            CREATE INDEX IF NOT EXISTS idx_calls_ts ON calls(timestamp DESC);

            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                content,
                content='messages',
                content_rowid='rowid',
                tokenize='unicode61 remove_diacritics 2'
            );

            CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
                INSERT INTO messages_fts(rowid, content) VALUES (new.rowid, new.content);
            END;

            CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
                INSERT INTO messages_fts(messages_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
            END;

            CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE ON messages BEGIN
                INSERT INTO messages_fts(messages_fts, rowid, content) VALUES ('delete', old.rowid, old.content);
                INSERT INTO messages_fts(rowid, content) VALUES (new.rowid, new.content);
            END;
            "#,
        )?;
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
        ];

        for (col, ddl) in additions {
            if !cols.contains(col) {
                conn.execute(ddl, [])?;
            }
        }
        Ok(())
    }

    pub fn stats(&self) -> AppResult<StoreStats> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let chats: i64 = conn.query_row("SELECT COUNT(*) FROM chats", [], |r| r.get(0))?;
        let messages: i64 = conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?;
        let contacts: i64 = conn.query_row("SELECT COUNT(*) FROM contacts", [], |r| r.get(0))?;
        let lid_mappings: i64 =
            conn.query_row("SELECT COUNT(*) FROM lid_mappings", [], |r| r.get(0))?;
        let reactions: i64 = conn.query_row("SELECT COUNT(*) FROM reactions", [], |r| r.get(0))?;
        Ok(StoreStats {
            chats: chats.max(0) as u64,
            messages: messages.max(0) as u64,
            contacts: contacts.max(0) as u64,
            lid_mappings: lid_mappings.max(0) as u64,
            reactions: reactions.max(0) as u64,
        })
    }

    pub fn upsert_chat(&self, chat: UpsertChat<'_>) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let now = Utc::now().timestamp();
        let last_ts = chat.last_message_time.map(|dt| dt.timestamp());
        let is_group = i64::from(is_group_jid(chat.jid));

        conn.execute(
            r#"
            INSERT INTO chats (jid, name, is_group, last_message_time, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(jid) DO UPDATE SET
                name = COALESCE(NULLIF(excluded.name, ''), chats.name),
                last_message_time = CASE
                    WHEN excluded.last_message_time IS NULL THEN chats.last_message_time
                    WHEN chats.last_message_time IS NULL THEN excluded.last_message_time
                    WHEN excluded.last_message_time > chats.last_message_time THEN excluded.last_message_time
                    ELSE chats.last_message_time
                END,
                updated_at = excluded.updated_at
            "#,
            params![chat.jid, chat.name, is_group, last_ts, now],
        )?;
        Ok(())
    }

    pub fn upsert_chat_state(&self, chat_jid: &str, patch: &ChatStatePatch) -> AppResult<()> {
        let trimmed = chat_jid.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let now = Utc::now().timestamp();
        let variants = expand_single_jid(&conn, trimmed)?;
        if variants.is_empty() {
            return Ok(());
        }

        let mut sets = vec!["updated_at = ?".to_string()];
        let mut set_values: Vec<Value> = vec![Value::Integer(now)];

        if let Some(u) = patch.unread_count {
            sets.push("unread_count = ?".to_string());
            set_values.push(Value::Integer(i64::from(u)));
        }
        if let Some(m) = patch.marked_as_unread {
            sets.push("marked_as_unread = ?".to_string());
            set_values.push(Value::Integer(i64::from(m)));
        }
        if let Some(a) = patch.is_archived {
            sets.push("is_archived = ?".to_string());
            set_values.push(Value::Integer(i64::from(a)));
        }
        if let Some(p) = patch.is_pinned {
            sets.push("is_pinned = ?".to_string());
            set_values.push(Value::Integer(i64::from(p)));
        }
        if let Some(mute_opt) = patch.mute_until {
            sets.push("mute_until = ?".to_string());
            set_values.push(match mute_opt {
                Some(ts) => Value::Integer(ts),
                None => Value::Null,
            });
        }
        if let Some(l) = patch.is_locked {
            sets.push("is_locked = ?".to_string());
            set_values.push(Value::Integer(i64::from(l)));
        }

        if sets.len() == 1 {
            return Ok(());
        }

        let ph = vec!["?"; variants.len()].join(", ");
        let mut values = set_values.clone();
        for v in &variants {
            values.push(Value::Text(v.clone()));
        }
        let sql = format!("UPDATE chats SET {} WHERE jid IN ({ph})", sets.join(", "));
        let affected = conn.execute(&sql, params_from_iter(values))?;
        if affected == 0 {
            let is_group = i64::from(is_group_jid(trimmed));
            conn.execute(
                r#"
                INSERT INTO chats (jid, is_group, updated_at)
                VALUES (?1, ?2, ?3)
                ON CONFLICT(jid) DO UPDATE SET updated_at = excluded.updated_at
                "#,
                params![trimmed, is_group, now],
            )?;
            let mut insert_vals = set_values;
            insert_vals.push(Value::Text(trimmed.to_string()));
            let single_sql = format!("UPDATE chats SET {} WHERE jid = ?", sets.join(", "));
            conn.execute(&single_sql, params_from_iter(insert_vals))?;
        }
        Ok(())
    }

    pub fn clear_chat_unread(&self, chat_jid: &str) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                unread_count: Some(0),
                marked_as_unread: Some(false),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_marked_as_unread(&self, chat_jid: &str, marked: bool) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                unread_count: if marked { None } else { Some(0) },
                marked_as_unread: Some(marked),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_archived(&self, chat_jid: &str, archived: bool) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                is_archived: Some(archived),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_pinned(&self, chat_jid: &str, pinned: bool) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                is_pinned: Some(pinned),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_muted(&self, chat_jid: &str, mute_until: Option<i64>) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                mute_until: Some(mute_until),
                ..Default::default()
            },
        )
    }

    pub fn set_chat_locked(&self, chat_jid: &str, locked: bool) -> AppResult<()> {
        self.upsert_chat_state(
            chat_jid,
            &ChatStatePatch {
                is_locked: Some(locked),
                ..Default::default()
            },
        )
    }

    /// Returns `true` if `chat_jid` (or any LID/PN equivalent) is currently marked locked.
    pub fn is_chat_locked(&self, chat_jid: &str) -> AppResult<bool> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(false);
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!("SELECT MAX(COALESCE(is_locked, 0)) FROM chats WHERE jid IN ({ph})");
        let val: Option<i64> = conn
            .query_row(&sql, params_from_iter(variants), |r| r.get(0))
            .optional()?
            .flatten();
        Ok(val.unwrap_or(0) != 0)
    }

    pub fn set_message_starred(
        &self,
        chat_jid: &str,
        message_id: &str,
        starred: bool,
    ) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!("UPDATE messages SET is_starred = ? WHERE id = ? AND chat_jid IN ({ph})");
        let mut params_vec = Vec::with_capacity(2 + variants.len());
        params_vec.push(Value::Integer(i64::from(starred)));
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        conn.execute(&sql, params_from_iter(params_vec))?;
        Ok(())
    }

    pub fn delete_message_local(&self, chat_jid: &str, message_id: &str) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!("DELETE FROM messages WHERE id = ? AND chat_jid IN ({ph})");
        let mut params_vec = Vec::with_capacity(1 + variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        conn.execute(&sql, params_from_iter(params_vec))?;
        Ok(())
    }

    pub fn clear_chat_local(&self, chat_jid: &str, delete_starred: bool) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = if delete_starred {
            format!("DELETE FROM messages WHERE chat_jid IN ({ph})")
        } else {
            format!("DELETE FROM messages WHERE chat_jid IN ({ph}) AND COALESCE(is_starred, 0) = 0")
        };
        conn.execute(&sql, params_from_iter(variants.iter()))?;
        let reset_sql =
            format!("UPDATE chats SET unread_count = 0, marked_as_unread = 0 WHERE jid IN ({ph})");
        conn.execute(&reset_sql, params_from_iter(variants))?;
        Ok(())
    }

    pub fn delete_chat_local(&self, chat_jid: &str) -> AppResult<()> {
        let mut conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            &format!("DELETE FROM reactions WHERE chat_jid IN ({ph})"),
            params_from_iter(variants.iter()),
        )?;
        tx.execute(
            &format!("DELETE FROM messages WHERE chat_jid IN ({ph})"),
            params_from_iter(variants.iter()),
        )?;
        tx.execute(
            &format!("DELETE FROM chats WHERE jid IN ({ph})"),
            params_from_iter(variants.iter()),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_call(&self, call: &CallRecord) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        conn.execute(
            r#"
            INSERT INTO calls (call_id, caller_jid, group_jid, is_video, is_group, status, timestamp)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(call_id) DO UPDATE SET
                status = excluded.status,
                timestamp = MAX(calls.timestamp, excluded.timestamp)
            "#,
            params![
                call.call_id,
                call.caller_jid,
                call.group_jid,
                i64::from(call.is_video),
                i64::from(call.is_group),
                call.status,
                call.timestamp.timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn list_calls(
        &self,
        limit: usize,
        page: usize,
        missed_only: bool,
        include_locked: bool,
    ) -> AppResult<Vec<CallRecord>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let limit = limit.clamp(1, 200) as i64;
        let offset = (page.saturating_mul(limit as usize)) as i64;

        let mut wheres = Vec::new();
        if missed_only {
            wheres.push("ca.status = 'missed'".to_string());
        }
        if !include_locked {
            wheres.push(
                r#"(
                    COALESCE(ch.is_locked, 0) = 0
                    AND COALESCE(ch_pn.is_locked, 0) = 0
                    AND NOT EXISTS (
                        SELECT 1 FROM lid_mappings lm_lk
                        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
                        WHERE lm_lk.pn_jid = ca.caller_jid AND c_lk.is_locked = 1
                    )
                )"#
                .to_string(),
            );
        }

        let where_clause = if wheres.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wheres.join(" AND "))
        };

        let sql = format!(
            r#"
            SELECT
                ca.call_id,
                COALESCE(lm.pn_jid, ca.caller_jid) AS resolved_caller,
                COALESCE(
                    NULLIF(ct.full_name, ''),
                    NULLIF(ct_pn.full_name, ''),
                    NULLIF(ct.push_name, ''),
                    NULLIF(ct_pn.push_name, ''),
                    NULLIF(ch.name, ''),
                    NULLIF(ch_pn.name, '')
                ) AS caller_name,
                ca.group_jid,
                ca.is_video,
                ca.is_group,
                ca.status,
                ca.timestamp
            FROM calls ca
            LEFT JOIN lid_mappings lm ON ca.caller_jid = lm.lid
            LEFT JOIN chats ch ON ca.caller_jid = ch.jid
            LEFT JOIN chats ch_pn ON lm.pn_jid = ch_pn.jid
            LEFT JOIN contacts ct ON ca.caller_jid = ct.jid
            LEFT JOIN contacts ct_pn ON lm.pn_jid = ct_pn.jid
            {where_clause}
            ORDER BY ca.timestamp DESC
            LIMIT ?1 OFFSET ?2
            "#
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![limit, offset], |row| {
            let is_video: i64 = row.get(4)?;
            let is_group: i64 = row.get(5)?;
            let ts: i64 = row.get(7)?;
            Ok(CallRecord {
                call_id: row.get(0)?,
                caller_jid: row.get(1)?,
                caller_name: row.get(2)?,
                group_jid: row.get(3)?,
                is_video: is_video != 0,
                is_group: is_group != 0,
                status: row.get(6)?,
                timestamp: ts_to_utc(ts),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn set_metadata(&self, key: &str, value: &str) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let now = Utc::now().timestamp();
        conn.execute(
            r#"
            INSERT INTO app_metadata (key, value, updated_at)
            VALUES (?1, ?2, ?3)
            ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = excluded.updated_at
            "#,
            params![key, value, now],
        )?;
        Ok(())
    }

    pub fn get_metadata(&self, key: &str) -> AppResult<Option<String>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        conn.query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            [key],
            |r| r.get(0),
        )
        .optional()
        .map_err(AppError::from)
    }

    pub fn upsert_poll(&self, poll: &StoredPoll) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let options_json = serde_json::to_string(&poll.options)
            .map_err(|e| AppError::Protocol(format!("failed serializing poll options: {e}")))?;
        conn.execute(
            r#"
            INSERT INTO polls (
                message_id, chat_jid, creator_jid, question, options_json,
                message_secret, selectable_count, timestamp
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(message_id, chat_jid) DO UPDATE SET
                creator_jid = excluded.creator_jid,
                question = excluded.question,
                options_json = excluded.options_json,
                message_secret = excluded.message_secret,
                selectable_count = excluded.selectable_count,
                timestamp = excluded.timestamp
            "#,
            params![
                poll.message_id,
                poll.chat_jid,
                poll.creator_jid,
                poll.question,
                options_json,
                poll.message_secret,
                i64::from(poll.selectable_count),
                poll.timestamp.timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn get_poll(&self, chat_jid: &str, message_id: &str) -> AppResult<Option<StoredPoll>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!(
            r#"
            SELECT message_id, chat_jid, creator_jid, question, options_json,
                   message_secret, selectable_count, timestamp
            FROM polls
            WHERE message_id = ? AND chat_jid IN ({ph})
            LIMIT 1
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        conn.query_row(&sql, params_from_iter(params_vec), |row| {
            let options_raw: String = row.get(4)?;
            let options: Vec<String> = serde_json::from_str(&options_raw).unwrap_or_default();
            let selectable: i64 = row.get(6)?;
            let ts: i64 = row.get(7)?;
            Ok(StoredPoll {
                message_id: row.get(0)?,
                chat_jid: row.get(1)?,
                creator_jid: row.get(2)?,
                question: row.get(3)?,
                options,
                message_secret: row.get(5)?,
                selectable_count: u32::try_from(selectable.max(0)).unwrap_or(1),
                timestamp: ts_to_utc(ts),
            })
        })
        .optional()
        .map_err(AppError::from)
    }

    pub fn upsert_poll_vote(&self, vote: &StoredPollVote) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        conn.execute(
            r#"
            INSERT INTO poll_votes (poll_message_id, chat_jid, voter_jid, enc_payload, enc_iv, timestamp)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(poll_message_id, chat_jid, voter_jid) DO UPDATE SET
                enc_payload = excluded.enc_payload,
                enc_iv = excluded.enc_iv,
                timestamp = excluded.timestamp
            "#,
            params![
                vote.poll_message_id,
                vote.chat_jid,
                vote.voter_jid,
                vote.enc_payload,
                vote.enc_iv,
                vote.timestamp.timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn list_poll_votes(
        &self,
        chat_jid: &str,
        poll_message_id: &str,
    ) -> AppResult<Vec<StoredPollVote>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(Vec::new());
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!(
            r#"
            SELECT poll_message_id, chat_jid, voter_jid, enc_payload, enc_iv, timestamp
            FROM poll_votes
            WHERE poll_message_id = ? AND chat_jid IN ({ph})
            ORDER BY timestamp ASC
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + variants.len());
        params_vec.push(Value::Text(poll_message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(5)?;
            Ok(StoredPollVote {
                poll_message_id: row.get(0)?,
                chat_jid: row.get(1)?,
                voter_jid: row.get(2)?,
                enc_payload: row.get(3)?,
                enc_iv: row.get(4)?,
                timestamp: ts_to_utc(ts),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn upsert_event(&self, ev: &StoredEvent) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        conn.execute(
            r#"
            INSERT INTO events (message_id, chat_jid, creator_jid, name, message_secret, timestamp)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            ON CONFLICT(message_id, chat_jid) DO UPDATE SET
                creator_jid = excluded.creator_jid,
                name = excluded.name,
                message_secret = excluded.message_secret,
                timestamp = excluded.timestamp
            "#,
            params![
                ev.message_id,
                ev.chat_jid,
                ev.creator_jid,
                ev.name,
                ev.message_secret,
                ev.timestamp.timestamp(),
            ],
        )?;
        Ok(())
    }

    pub fn get_event(&self, chat_jid: &str, message_id: &str) -> AppResult<Option<StoredEvent>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, chat_jid)?;
        if variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let sql = format!(
            r#"
            SELECT message_id, chat_jid, creator_jid, name, message_secret, timestamp
            FROM events
            WHERE message_id = ? AND chat_jid IN ({ph})
            LIMIT 1
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in variants {
            params_vec.push(Value::Text(c));
        }
        conn.query_row(&sql, params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(5)?;
            Ok(StoredEvent {
                message_id: row.get(0)?,
                chat_jid: row.get(1)?,
                creator_jid: row.get(2)?,
                name: row.get(3)?,
                message_secret: row.get(4)?,
                timestamp: ts_to_utc(ts),
            })
        })
        .optional()
        .map_err(AppError::from)
    }

    /// Lists WhatsApp Status/Story updates from `status@broadcast`, optionally filtered by sender.
    pub fn list_statuses(
        &self,
        sender_filter: Option<&str>,
        after: Option<DateTime<Utc>>,
        limit: usize,
        page: usize,
        include_locked: bool,
    ) -> AppResult<Vec<StatusUpdateRecord>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let limit = limit.clamp(1, 200) as i64;
        let offset = (page.saturating_mul(limit as usize)) as i64;

        let mut wheres = vec!["m.chat_jid = 'status@broadcast'".to_string()];
        let mut params_vec: Vec<Value> = Vec::new();

        if !include_locked {
            wheres.push(
                r#"(
                    COALESCE(sc_lock.is_locked, 0) = 0
                    AND NOT EXISTS (
                        SELECT 1 FROM lid_mappings lm_slk
                        JOIN chats c_slk ON c_slk.jid = lm_slk.lid
                        WHERE lm_slk.pn_jid = COALESCE(lm_sender.pn_jid, m.sender) AND c_slk.is_locked = 1
                    )
                )"#
                .to_string(),
            );
        }

        if let Some(after_dt) = after {
            wheres.push("m.timestamp > ?".to_string());
            params_vec.push(Value::Integer(after_dt.timestamp()));
        }

        if let Some(sender) = sender_filter.map(str::trim).filter(|s| !s.is_empty()) {
            let pat = format!("%{}%", sender.trim_start_matches('+'));
            wheres.push(
                "(LOWER(COALESCE(ct.full_name, ct_pn.full_name, ct.push_name, ct_pn.push_name, '')) LIKE LOWER(?) OR m.sender LIKE ? OR COALESCE(lm_sender.pn_jid, '') LIKE ?)"
                    .to_string(),
            );
            params_vec.push(Value::Text(pat.clone()));
            params_vec.push(Value::Text(pat.clone()));
            params_vec.push(Value::Text(pat));
        }

        params_vec.push(Value::Integer(limit));
        params_vec.push(Value::Integer(offset));

        let sql = format!(
            r#"
            SELECT
                m.id,
                COALESCE(lm_sender.pn_jid, m.sender) AS resolved_sender,
                COALESCE(
                    NULLIF(ct.full_name, ''),
                    NULLIF(ct_pn.full_name, ''),
                    NULLIF(ct.push_name, ''),
                    NULLIF(ct_pn.push_name, ''),
                    NULLIF(sc_lock.name, '')
                ) AS sender_name,
                m.content,
                m.timestamp,
                m.is_from_me,
                m.media_type,
                m.mime_type
            FROM messages m
            LEFT JOIN lid_mappings lm_sender ON m.sender = lm_sender.lid
            LEFT JOIN contacts ct ON m.sender = ct.jid
            LEFT JOIN contacts ct_pn ON lm_sender.pn_jid = ct_pn.jid
            LEFT JOIN chats sc_lock ON COALESCE(lm_sender.pn_jid, m.sender) = sc_lock.jid
            WHERE {}
            ORDER BY m.timestamp DESC
            LIMIT ? OFFSET ?
            "#,
            wheres.join(" AND ")
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(4)?;
            let is_from_me: i64 = row.get(5)?;
            Ok(StatusUpdateRecord {
                id: row.get(0)?,
                sender: row.get(1)?,
                sender_name: row.get(2)?,
                content: row.get(3)?,
                timestamp: ts_to_utc(ts),
                is_from_me: is_from_me != 0,
                media_type: row.get(6)?,
                mime_type: row.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn upsert_contact(&self, contact: UpsertContact<'_>) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let now = Utc::now().timestamp();
        conn.execute(
            r#"
            INSERT INTO contacts (jid, phone, push_name, full_name, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(jid) DO UPDATE SET
                phone = COALESCE(NULLIF(excluded.phone, ''), contacts.phone),
                push_name = COALESCE(NULLIF(excluded.push_name, ''), contacts.push_name),
                full_name = COALESCE(NULLIF(excluded.full_name, ''), contacts.full_name),
                updated_at = excluded.updated_at
            "#,
            params![
                contact.jid,
                contact.phone,
                contact.push_name,
                contact.full_name,
                now
            ],
        )?;
        Ok(())
    }

    pub fn upsert_lid_mapping(&self, lid: &str, pn_jid: &str) -> AppResult<()> {
        self.upsert_lid_mappings_batch(&[(lid.to_string(), pn_jid.to_string())])
    }

    /// Inserts or updates a batch of `LID <-> phone JID` mappings in a single transaction.
    pub fn upsert_lid_mappings_batch(&self, pairs: &[(String, String)]) -> AppResult<()> {
        if pairs.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().expect("sqlite store lock poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = Utc::now().timestamp();
        {
            let mut stmt = tx.prepare_cached(
                r#"
                INSERT INTO lid_mappings (lid, pn_jid, phone, updated_at)
                VALUES (?1, ?2, ?3, ?4)
                ON CONFLICT(lid) DO UPDATE SET
                    pn_jid = excluded.pn_jid,
                    phone = excluded.phone,
                    updated_at = excluded.updated_at
                "#,
            )?;
            for (lid, pn) in pairs {
                let lid_trim = lid.trim();
                let pn_trim = pn.trim();
                if lid_trim.is_empty() || pn_trim.is_empty() {
                    continue;
                }
                let phone = extract_phone(pn_trim);
                stmt.execute(params![lid_trim, pn_trim, phone, now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Synchronizes LID <-> Phone mappings in bulk from `whatsapp-rust`'s `session.db` (read-only).
    pub fn sync_lid_mappings_from_session_db(&self, session_db_path: &Path) -> AppResult<usize> {
        if !session_db_path.exists() {
            return Ok(0);
        }
        let s_conn = Connection::open_with_flags(
            session_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let _ = s_conn.busy_timeout(std::time::Duration::from_millis(2000));

        let has_table: i64 = s_conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='lid_pn_mapping'",
            [],
            |r| r.get(0),
        )?;
        if has_table == 0 {
            return Ok(0);
        }

        let mut stmt = s_conn.prepare(
            "SELECT lid, phone_number FROM lid_pn_mapping WHERE lid <> '' AND phone_number <> ''",
        )?;
        let raw_pairs: Vec<(String, String)> = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut normalized = Vec::with_capacity(raw_pairs.len());
        for (raw_lid, raw_pn) in raw_pairs {
            let lid_clean = raw_lid.trim();
            let pn_clean = raw_pn.trim();
            if lid_clean.is_empty() || pn_clean.is_empty() {
                continue;
            }
            let lid_jid = if lid_clean.contains('@') {
                lid_clean.to_string()
            } else {
                format!("{lid_clean}@lid")
            };
            let pn_jid = match normalize_recipient(pn_clean) {
                Ok(n) => n,
                Err(_) => continue,
            };
            if lid_jid.ends_with("@lid") && pn_jid.ends_with("@s.whatsapp.net") {
                normalized.push((lid_jid, pn_jid));
            }
        }

        let count = normalized.len();
        self.upsert_lid_mappings_batch(&normalized)?;
        Ok(count)
    }

    /// Reads our own connected phone JID from `session.db`'s `device` table in read-only mode.
    pub fn read_own_pn_from_session_db(session_db_path: &Path) -> Option<String> {
        if !session_db_path.exists() {
            return None;
        }
        let s_conn = Connection::open_with_flags(
            session_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        let _ = s_conn.busy_timeout(std::time::Duration::from_millis(1000));
        let pn: Option<String> = s_conn
            .query_row("SELECT pn FROM device ORDER BY id ASC LIMIT 1", [], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten();
        pn.and_then(|raw| {
            let phone = extract_phone(&raw);
            normalize_recipient(&phone).ok()
        })
    }

    /// Records a single tool invocation into `tool_usage` for latency and token observability.
    pub fn record_tool_usage(
        &self,
        source: &str,
        tool: &str,
        latency_ms: f64,
        response_bytes: usize,
        success: bool,
    ) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let ts = Utc::now().timestamp();
        let est_tokens = (response_bytes / 4) as i64;
        conn.execute(
            r#"
            INSERT INTO tool_usage (ts, source, tool, latency_ms, response_bytes, est_tokens, success)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            "#,
            params![
                ts,
                source,
                tool,
                latency_ms,
                response_bytes as i64,
                est_tokens,
                i64::from(success)
            ],
        )?;
        Ok(())
    }

    /// Aggregates per-tool consumption/latency stats plus live process and store metrics.
    pub fn usage_stats(&self, window_hours: u64, store_dir: &Path) -> AppResult<UsageSummary> {
        let hours = window_hours.clamp(1, 24 * 365);
        let cutoff = (Utc::now() - Duration::hours(hours as i64)).timestamp();
        let store_stats = self.stats()?;
        let resources = collect_process_stats(store_dir);

        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let mut stmt = conn.prepare_cached(
            r#"
            SELECT tool, latency_ms, response_bytes, est_tokens, success
            FROM tool_usage
            WHERE ts >= ?1
            ORDER BY tool ASC, latency_ms ASC
            "#,
        )?;

        struct Acc {
            latencies: Vec<f64>,
            errors: u64,
            total_bytes: u64,
            est_tokens: u64,
        }

        let mut grouped: HashMap<String, Acc> = HashMap::new();
        let mut total_calls = 0u64;
        let mut total_errors = 0u64;
        let mut total_response_bytes = 0u64;
        let mut total_est_tokens = 0u64;

        let rows = stmt.query_map([cutoff], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, f64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;

        for row in rows {
            let (tool, lat, bytes_i, tokens_i, ok_i) = row?;
            let bytes = bytes_i.max(0) as u64;
            let tokens = tokens_i.max(0) as u64;
            let is_err = ok_i == 0;

            total_calls += 1;
            if is_err {
                total_errors += 1;
            }
            total_response_bytes += bytes;
            total_est_tokens += tokens;

            let entry = grouped.entry(tool).or_insert_with(|| Acc {
                latencies: Vec::new(),
                errors: 0,
                total_bytes: 0,
                est_tokens: 0,
            });
            entry.latencies.push(lat);
            if is_err {
                entry.errors += 1;
            }
            entry.total_bytes += bytes;
            entry.est_tokens += tokens;
        }

        let mut by_tool: Vec<ToolUsageStat> = grouped
            .into_iter()
            .map(|(tool, mut acc)| {
                acc.latencies
                    .sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                let calls = acc.latencies.len() as u64;
                let sum: f64 = acc.latencies.iter().sum();
                let avg_ms = if calls > 0 {
                    ((sum / calls as f64) * 100.0).round() / 100.0
                } else {
                    0.0
                };
                ToolUsageStat {
                    tool,
                    calls,
                    errors: acc.errors,
                    avg_ms,
                    p50_ms: percentile_sorted(&acc.latencies, 0.50),
                    p95_ms: percentile_sorted(&acc.latencies, 0.95),
                    total_bytes: acc.total_bytes,
                    est_tokens: acc.est_tokens,
                }
            })
            .collect();

        by_tool.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.tool.cmp(&b.tool)));

        Ok(UsageSummary {
            window_hours: hours,
            total_calls,
            total_errors,
            total_response_bytes,
            total_est_tokens,
            by_tool,
            resources,
            store: store_stats,
        })
    }

    /// Resolves a `@lid` to its mapped `@s.whatsapp.net` JID if known, otherwise returns input.
    pub fn resolve_lid_to_pn(&self, jid: &str) -> AppResult<String> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let resolved: Option<String> = conn
            .query_row(
                "SELECT pn_jid FROM lid_mappings WHERE lid = ?1 LIMIT 1",
                [jid.trim()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(resolved.unwrap_or_else(|| jid.trim().to_string()))
    }

    /// Returns all known equivalent JIDs (`@lid` and `@s.whatsapp.net`) for `raw_jid` using `lid_mappings`.
    pub fn resolve_jid_equivalents(&self, raw_jid: &str) -> Vec<String> {
        let trimmed = raw_jid.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let mut seeds = BTreeSet::new();
        seeds.insert(trimmed.to_string());
        if let Ok(norm) = normalize_recipient(trimmed) {
            seeds.insert(norm);
        }

        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let current: Vec<String> = seeds.iter().cloned().collect();
        for item in current {
            if let Ok(mut stmt) =
                conn.prepare_cached("SELECT pn_jid FROM lid_mappings WHERE lid = ?1")
                && let Ok(rows) = stmt.query_map([&item], |r| r.get::<_, String>(0))
            {
                for pn in rows.flatten() {
                    if !pn.trim().is_empty() {
                        seeds.insert(pn);
                    }
                }
            }
            if let Ok(mut stmt) =
                conn.prepare_cached("SELECT lid FROM lid_mappings WHERE pn_jid = ?1")
                && let Ok(rows) = stmt.query_map([&item], |r| r.get::<_, String>(0))
            {
                for lid in rows.flatten() {
                    if !lid.trim().is_empty() {
                        seeds.insert(lid);
                    }
                }
            }
        }
        seeds.into_iter().collect()
    }

    pub fn upsert_reaction(
        &self,
        chat_jid: &str,
        message_id: &str,
        sender: &str,
        emoji: &str,
        timestamp: DateTime<Utc>,
    ) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        let sender_variants = expand_single_jid(&conn, sender)?;
        if chat_variants.is_empty() || sender_variants.is_empty() {
            return Ok(());
        }

        let emoji_trim = emoji.trim();
        if emoji_trim.is_empty() {
            let chat_ph = vec!["?"; chat_variants.len()].join(", ");
            let sender_ph = vec!["?"; sender_variants.len()].join(", ");
            let sql = format!(
                "DELETE FROM reactions WHERE message_id = ? AND chat_jid IN ({chat_ph}) AND sender IN ({sender_ph})"
            );
            let mut params_vec =
                Vec::with_capacity(1 + chat_variants.len() + sender_variants.len());
            params_vec.push(Value::Text(message_id.trim().to_string()));
            for c in chat_variants {
                params_vec.push(Value::Text(c));
            }
            for s in sender_variants {
                params_vec.push(Value::Text(s));
            }
            conn.execute(&sql, params_from_iter(params_vec))?;
        } else {
            let chat_ph = vec!["?"; chat_variants.len()].join(", ");
            let find_chat_sql = format!(
                "SELECT chat_jid FROM messages WHERE id = ? AND chat_jid IN ({chat_ph}) LIMIT 1"
            );
            let mut lookup_params = Vec::with_capacity(1 + chat_variants.len());
            lookup_params.push(Value::Text(message_id.trim().to_string()));
            for c in &chat_variants {
                lookup_params.push(Value::Text(c.clone()));
            }
            let canonical_chat: String = conn
                .query_row(&find_chat_sql, params_from_iter(lookup_params), |r| {
                    r.get(0)
                })
                .optional()?
                .unwrap_or_else(|| chat_jid.trim().to_string());

            conn.execute(
                r#"
                INSERT INTO reactions (message_id, chat_jid, sender, emoji, timestamp)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT(message_id, chat_jid, sender) DO UPDATE SET
                    emoji = excluded.emoji,
                    timestamp = excluded.timestamp
                "#,
                params![
                    message_id.trim(),
                    canonical_chat,
                    sender.trim(),
                    emoji_trim,
                    timestamp.timestamp()
                ],
            )?;
        }
        Ok(())
    }

    pub fn get_reactions(
        &self,
        chat_jid: &str,
        message_id: &str,
    ) -> AppResult<Vec<ReactionRecord>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(Vec::new());
        }
        let chat_ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            SELECT COALESCE(lm.pn_jid, r.sender), r.emoji, r.timestamp
            FROM reactions r
            LEFT JOIN lid_mappings lm ON r.sender = lm.lid
            WHERE r.message_id = ? AND r.chat_jid IN ({chat_ph})
            ORDER BY r.timestamp ASC
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + chat_variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in chat_variants {
            params_vec.push(Value::Text(c));
        }
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), |row| {
            let ts: i64 = row.get(2)?;
            Ok(ReactionRecord {
                sender: row.get(0)?,
                emoji: row.get(1)?,
                timestamp: ts_to_utc(ts),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn apply_message_edit(
        &self,
        chat_jid: &str,
        message_id: &str,
        new_content: &str,
    ) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(());
        }
        let chat_ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            UPDATE messages
            SET content = ?, is_edited = 1
            WHERE id = ? AND chat_jid IN ({chat_ph})
            "#
        );
        let mut params_vec = Vec::with_capacity(2 + chat_variants.len());
        params_vec.push(Value::Text(new_content.to_string()));
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in chat_variants {
            params_vec.push(Value::Text(c));
        }
        conn.execute(&sql, params_from_iter(params_vec))?;
        Ok(())
    }

    pub fn mark_message_deleted(&self, chat_jid: &str, message_id: &str) -> AppResult<()> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(());
        }
        let chat_ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            UPDATE messages
            SET content = '',
                is_deleted = 1,
                media_type = NULL,
                filename = NULL,
                mime_type = NULL,
                direct_path = NULL,
                media_url = NULL,
                media_key = NULL,
                file_sha256 = NULL,
                file_enc_sha256 = NULL,
                file_length = NULL
            WHERE id = ? AND chat_jid IN ({chat_ph})
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + chat_variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in chat_variants {
            params_vec.push(Value::Text(c));
        }
        conn.execute(&sql, params_from_iter(params_vec))?;
        Ok(())
    }

    pub fn upsert_message(&self, msg: &UpsertMessage) -> AppResult<()> {
        self.upsert_messages_batch_with_unread(std::slice::from_ref(msg), false)
    }

    /// Inserts or updates a live message, updating `unread_count` when it is newly received.
    pub fn upsert_live_message(&self, msg: &UpsertMessage) -> AppResult<()> {
        self.upsert_messages_batch_with_unread(std::slice::from_ref(msg), true)
    }

    /// Inserts or updates a batch of messages and their chats in a single WAL transaction.
    pub fn upsert_messages_batch(&self, messages: &[UpsertMessage]) -> AppResult<()> {
        self.upsert_messages_batch_with_unread(messages, false)
    }

    /// Inserts or updates a batch of messages; when `track_unread` is true, increments `unread_count`
    /// for newly inserted inbound messages and clears it on outbound self messages.
    pub fn upsert_messages_batch_with_unread(
        &self,
        messages: &[UpsertMessage],
        track_unread: bool,
    ) -> AppResult<()> {
        if messages.is_empty() {
            return Ok(());
        }

        let mut conn = self.conn.lock().expect("sqlite store lock poisoned");
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = Utc::now().timestamp();

        {
            let mut exists_stmt =
                tx.prepare_cached("SELECT 1 FROM messages WHERE id = ?1 AND chat_jid = ?2")?;

            let mut chat_stmt = tx.prepare_cached(
                r#"
                INSERT INTO chats (jid, name, is_group, last_message_time, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5)
                ON CONFLICT(jid) DO UPDATE SET
                    name = COALESCE(NULLIF(excluded.name, ''), chats.name),
                    last_message_time = CASE
                        WHEN chats.last_message_time IS NULL THEN excluded.last_message_time
                        WHEN excluded.last_message_time > chats.last_message_time THEN excluded.last_message_time
                        ELSE chats.last_message_time
                    END,
                    updated_at = excluded.updated_at
                "#,
            )?;

            let mut inc_unread_stmt = tx.prepare_cached(
                "UPDATE chats SET unread_count = unread_count + 1, updated_at = ?2 WHERE jid = ?1",
            )?;

            let mut clear_unread_stmt = tx.prepare_cached(
                "UPDATE chats SET unread_count = 0, marked_as_unread = 0, updated_at = ?2 WHERE jid = ?1",
            )?;

            let mut msg_stmt = tx.prepare_cached(
                r#"
                INSERT INTO messages (
                    id, chat_jid, sender, content, timestamp, is_from_me,
                    media_type, filename, mime_type,
                    quoted_message_id, is_edited, is_deleted, is_forwarded,
                    direct_path, media_url, media_key, file_sha256, file_enc_sha256, file_length
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
                ON CONFLICT(id, chat_jid) DO UPDATE SET
                    sender = excluded.sender,
                    content = CASE
                        WHEN messages.is_deleted = 1 THEN messages.content
                        WHEN excluded.content <> '' THEN excluded.content
                        ELSE messages.content
                    END,
                    timestamp = excluded.timestamp,
                    is_from_me = excluded.is_from_me,
                    media_type = COALESCE(excluded.media_type, messages.media_type),
                    filename = COALESCE(excluded.filename, messages.filename),
                    mime_type = COALESCE(excluded.mime_type, messages.mime_type),
                    quoted_message_id = COALESCE(excluded.quoted_message_id, messages.quoted_message_id),
                    is_edited = MAX(messages.is_edited, excluded.is_edited),
                    is_deleted = MAX(messages.is_deleted, excluded.is_deleted),
                    is_forwarded = MAX(messages.is_forwarded, excluded.is_forwarded),
                    direct_path = COALESCE(excluded.direct_path, messages.direct_path),
                    media_url = COALESCE(excluded.media_url, messages.media_url),
                    media_key = COALESCE(excluded.media_key, messages.media_key),
                    file_sha256 = COALESCE(excluded.file_sha256, messages.file_sha256),
                    file_enc_sha256 = COALESCE(excluded.file_enc_sha256, messages.file_enc_sha256),
                    file_length = COALESCE(excluded.file_length, messages.file_length)
                "#,
            )?;

            for msg in messages {
                let already_exists = if track_unread {
                    exists_stmt
                        .query_row(params![msg.id, msg.chat_jid], |r| r.get::<_, i64>(0))
                        .optional()?
                        .is_some()
                } else {
                    true
                };

                let ts = msg.timestamp.timestamp();
                let is_group = i64::from(is_group_jid(&msg.chat_jid));
                chat_stmt.execute(params![msg.chat_jid, msg.chat_name, is_group, ts, now])?;

                let file_len = msg.file_length.map(|v| v as i64);
                msg_stmt.execute(params![
                    msg.id,
                    msg.chat_jid,
                    msg.sender,
                    msg.content,
                    ts,
                    i64::from(msg.is_from_me),
                    msg.media_type,
                    msg.filename,
                    msg.mime_type,
                    msg.quoted_message_id,
                    i64::from(msg.is_edited),
                    i64::from(msg.is_deleted),
                    i64::from(msg.is_forwarded),
                    msg.direct_path,
                    msg.media_url,
                    msg.media_key,
                    msg.file_sha256,
                    msg.file_enc_sha256,
                    file_len,
                ])?;

                if track_unread
                    && !already_exists
                    && msg.chat_jid != "status@broadcast"
                    && !msg.chat_jid.ends_with("@broadcast")
                {
                    let variants = expand_single_jid(&tx, &msg.chat_jid)?;
                    if msg.is_from_me {
                        for jid in &variants {
                            clear_unread_stmt.execute(params![jid, now])?;
                        }
                    } else {
                        for jid in &variants {
                            inc_unread_stmt.execute(params![jid, now])?;
                        }
                    }
                }
            }
        }

        tx.commit()?;
        Ok(())
    }

    pub fn search_contacts(&self, query: &str) -> AppResult<Vec<ContactRecord>> {
        self.search_contacts_with_lock(query, false)
    }

    pub fn search_contacts_with_lock(
        &self,
        query: &str,
        include_locked: bool,
    ) -> AppResult<Vec<ContactRecord>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let q = format!("%{}%", query.trim());

        let contact_lock_filter = if include_locked {
            ""
        } else {
            r#"
              AND COALESCE(ch_c.is_locked, 0) = 0
              AND COALESCE(ch_cpn.is_locked, 0) = 0
              AND NOT EXISTS (
                  SELECT 1 FROM lid_mappings lm_lk
                  JOIN chats c_lk ON c_lk.jid = lm_lk.lid
                  WHERE lm_lk.pn_jid = COALESCE(lm.pn_jid, c.jid) AND c_lk.is_locked = 1
              )
            "#
        };

        let chat_lock_filter = if include_locked {
            ""
        } else {
            r#"
              AND COALESCE(ch.is_locked, 0) = 0
              AND NOT EXISTS (
                  SELECT 1 FROM lid_mappings lm_lk
                  JOIN chats c_lk ON c_lk.jid = lm_lk.lid
                  WHERE lm_lk.pn_jid = ch.jid AND c_lk.is_locked = 1
              )
            "#
        };

        let sql = format!(
            r#"
            SELECT COALESCE(lm.pn_jid, c.jid) AS resolved_jid,
                   COALESCE(NULLIF(lm.phone, ''), c.phone) AS resolved_phone,
                   COALESCE(NULLIF(c.full_name, ''), NULLIF(c.push_name, ''), NULLIF(cpn.full_name, ''), cpn.push_name) AS display_name
            FROM contacts c
            LEFT JOIN lid_mappings lm ON c.jid = lm.lid
            LEFT JOIN contacts cpn ON lm.pn_jid = cpn.jid
            LEFT JOIN chats ch_c ON c.jid = ch_c.jid
            LEFT JOIN chats ch_cpn ON lm.pn_jid = ch_cpn.jid
            WHERE (LOWER(COALESCE(c.full_name, '')) LIKE LOWER(?1)
               OR LOWER(COALESCE(c.push_name, '')) LIKE LOWER(?1)
               OR c.phone LIKE ?1
               OR c.jid LIKE ?1
               OR COALESCE(lm.phone, '') LIKE ?1)
              {contact_lock_filter}
            UNION
            SELECT COALESCE(lm.pn_jid, ch.jid) AS resolved_jid,
                   COALESCE(NULLIF(lm.phone, ''),
                       CASE
                           WHEN instr(ch.jid, '@') > 0 THEN substr(ch.jid, 1, instr(ch.jid, '@') - 1)
                           ELSE ch.jid
                       END
                   ) AS resolved_phone,
                   ch.name AS display_name
            FROM chats ch
            LEFT JOIN lid_mappings lm ON ch.jid = lm.lid
            WHERE ch.is_group = 0
              AND ch.jid NOT IN (SELECT jid FROM contacts)
              AND (LOWER(COALESCE(ch.name, '')) LIKE LOWER(?1) OR ch.jid LIKE ?1 OR COALESCE(lm.phone, '') LIKE ?1)
              {chat_lock_filter}
            ORDER BY display_name ASC, resolved_jid ASC
            LIMIT 50
            "#
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([q], |row| {
            Ok(ContactRecord {
                jid: row.get(0)?,
                phone_number: row.get(1)?,
                name: row.get(2)?,
            })
        })?;

        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn list_messages(&self, query: &MessageQuery) -> AppResult<Vec<MessageRecord>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let limit = query.limit.clamp(1, 200) as i64;
        let offset = (query.page.saturating_mul(limit as usize)) as i64;

        let mut sql = String::from(BASE_MESSAGE_SELECT);
        let mut wheres = Vec::new();
        let mut params_vec: Vec<Value> = Vec::new();

        if !query.include_locked {
            wheres.push(MSG_NOT_LOCKED_PREDICATE.to_string());
        }
        if query.starred_only {
            wheres.push("COALESCE(m.is_starred, 0) = 1".to_string());
        }

        if let Some(ref allowed) = query.allowed_chats {
            let expanded = expand_allowed_jids(&conn, allowed)?;
            if expanded.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = vec!["?"; expanded.len()].join(", ");
            wheres.push(format!("m.chat_jid IN ({placeholders})"));
            for jid in expanded {
                params_vec.push(Value::Text(jid));
            }
        }

        if let Some(ref text_query) = query.query {
            let trimmed = text_query.trim();
            if !trimmed.is_empty() {
                if let Some(fts_query) = build_fts_query(trimmed) {
                    sql.push_str("JOIN messages_fts ON messages_fts.rowid = m.rowid\n");
                    wheres.push("messages_fts MATCH ?".to_string());
                    params_vec.push(Value::Text(fts_query));
                } else {
                    wheres.push("LOWER(m.content) LIKE LOWER(?)".to_string());
                    params_vec.push(Value::Text(format!("%{trimmed}%")));
                }
            }
        }

        if let Some(after) = query.after {
            wheres.push("m.timestamp > ?".to_string());
            params_vec.push(Value::Integer(after.timestamp()));
        }
        if let Some(before) = query.before {
            wheres.push("m.timestamp < ?".to_string());
            params_vec.push(Value::Integer(before.timestamp()));
        }
        if let Some(ref chat_jid) = query.chat_jid {
            let trimmed = chat_jid.trim();
            if !trimmed.is_empty() {
                wheres.push(
                    "(m.chat_jid = ? OR lm_chat.pn_jid = ? OR m.chat_jid IN (SELECT lid FROM lid_mappings WHERE pn_jid = ?))"
                        .to_string(),
                );
                params_vec.push(Value::Text(trimmed.to_string()));
                params_vec.push(Value::Text(trimmed.to_string()));
                params_vec.push(Value::Text(trimmed.to_string()));
            }
        }
        if let Some(ref phone) = query.sender_phone_number {
            let trimmed = phone.trim().trim_start_matches('+');
            if !trimmed.is_empty() {
                wheres.push(
                    "(m.sender = ? OR m.sender LIKE ? OR lm_sender.phone = ? OR lm_sender.pn_jid LIKE ?)"
                        .to_string(),
                );
                params_vec.push(Value::Text(trimmed.to_string()));
                params_vec.push(Value::Text(format!("{trimmed}@%")));
                params_vec.push(Value::Text(trimmed.to_string()));
                params_vec.push(Value::Text(format!("{trimmed}@%")));
            }
        }

        if !wheres.is_empty() {
            sql.push_str("WHERE ");
            sql.push_str(&wheres.join(" AND "));
            sql.push('\n');
        }

        sql.push_str("ORDER BY m.timestamp DESC\nLIMIT ? OFFSET ?");
        params_vec.push(Value::Integer(limit));
        params_vec.push(Value::Integer(offset));

        let mut stmt = conn.prepare(&sql)?;
        let mut records = stmt
            .query_map(params_from_iter(params_vec), map_message_row)?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        attach_reactions(&conn, &mut records)?;
        Ok(records)
    }

    pub fn list_chats(
        &self,
        query: Option<&str>,
        limit: usize,
        page: usize,
        include_last_message: bool,
        sort_by: ChatSortBy,
        include_broadcasts: bool,
    ) -> AppResult<Vec<ChatSummary>> {
        self.list_chats_query(&ChatListQuery {
            query: query.map(str::to_string),
            limit,
            page,
            include_last_message,
            sort_by,
            include_broadcasts,
            ..Default::default()
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_chats_scoped(
        &self,
        query: Option<&str>,
        limit: usize,
        page: usize,
        include_last_message: bool,
        sort_by: ChatSortBy,
        include_broadcasts: bool,
        allowed_chats: Option<&HashSet<String>>,
    ) -> AppResult<Vec<ChatSummary>> {
        self.list_chats_query(&ChatListQuery {
            query: query.map(str::to_string),
            limit,
            page,
            include_last_message,
            sort_by,
            include_broadcasts,
            allowed_chats: allowed_chats.cloned(),
            ..Default::default()
        })
    }

    pub fn list_chats_query(&self, opts: &ChatListQuery) -> AppResult<Vec<ChatSummary>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let limit = opts.limit.clamp(1, 200) as i64;
        let offset = (opts.page.saturating_mul(limit as usize)) as i64;

        let order_clause = match opts.sort_by {
            ChatSortBy::Name => {
                format!("ORDER BY LOWER(COALESCE({CHAT_DISPLAY_NAME_EXPR}, c.jid)) ASC")
            }
            ChatSortBy::LastActive => {
                "ORDER BY COALESCE(c.is_pinned, 0) DESC, COALESCE(lm.timestamp, c.last_message_time, 0) DESC".to_string()
            }
        };

        let select_last = if opts.include_last_message {
            "lm.content, COALESCE(lm_s.pn_jid, lm.sender), lm.is_from_me, COALESCE(lm.timestamp, c.last_message_time)"
        } else {
            "NULL, NULL, NULL, COALESCE(lm.timestamp, c.last_message_time)"
        };

        let mut sql = format!(
            r#"
            SELECT
                c.jid,
                {CHAT_DISPLAY_NAME_EXPR} AS display_name,
                c.is_group,
                {select_last},
                {CHAT_STATE_SELECT_COLS}
            FROM chats c
            LEFT JOIN lid_mappings lidm ON c.jid = lidm.lid
            LEFT JOIN chats cp ON lidm.pn_jid = cp.jid
            LEFT JOIN contacts ct_direct ON c.jid = ct_direct.jid
            LEFT JOIN contacts ct ON lidm.pn_jid = ct.jid
            LEFT JOIN messages lm ON lm.rowid = (
                SELECT m2.rowid
                FROM messages m2
                WHERE m2.chat_jid = c.jid
                ORDER BY m2.timestamp DESC
                LIMIT 1
            )
            LEFT JOIN lid_mappings lm_s ON lm.sender = lm_s.lid
            "#
        );

        let mut wheres = Vec::new();
        let mut params_vec: Vec<Value> = Vec::new();

        if opts.locked_only {
            wheres.push(format!("NOT {CHAT_NOT_LOCKED_PREDICATE}"));
        } else if !opts.include_locked {
            wheres.push(CHAT_NOT_LOCKED_PREDICATE.to_string());
        }

        if opts.unread_only {
            wheres.push(
                "(COALESCE(c.unread_count, 0) > 0 OR COALESCE(c.marked_as_unread, 0) = 1)"
                    .to_string(),
            );
        }

        if opts.archived_only {
            wheres.push("COALESCE(c.is_archived, 0) = 1".to_string());
        } else if !opts.include_archived {
            wheres.push("COALESCE(c.is_archived, 0) = 0".to_string());
        }

        if let Some(ref allowed) = opts.allowed_chats {
            let expanded = expand_allowed_jids(&conn, allowed)?;
            if expanded.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = vec!["?"; expanded.len()].join(", ");
            wheres.push(format!("c.jid IN ({placeholders})"));
            for jid in expanded {
                params_vec.push(Value::Text(jid));
            }
        }

        if !opts.include_broadcasts {
            wheres.push("c.jid <> 'status@broadcast' AND c.jid NOT LIKE '%@broadcast'".to_string());
        }

        if let Some(q) = opts
            .query
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            wheres.push(format!(
                "(LOWER(COALESCE({CHAT_DISPLAY_NAME_EXPR}, '')) LIKE LOWER(?) OR LOWER(c.jid) LIKE LOWER(?) OR LOWER(COALESCE(lidm.pn_jid, '')) LIKE LOWER(?))"
            ));
            let pattern = format!("%{q}%");
            params_vec.push(Value::Text(pattern.clone()));
            params_vec.push(Value::Text(pattern.clone()));
            params_vec.push(Value::Text(pattern));
        }

        if !wheres.is_empty() {
            sql.push_str("WHERE ");
            sql.push_str(&wheres.join(" AND "));
            sql.push('\n');
        }

        sql.push_str(&order_clause);
        sql.push_str("\nLIMIT ? OFFSET ?");
        params_vec.push(Value::Integer(limit));
        params_vec.push(Value::Integer(offset));

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), map_chat_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn get_chat(
        &self,
        chat_jid: &str,
        include_last_message: bool,
    ) -> AppResult<Option<ChatSummary>> {
        self.get_chat_with_lock(chat_jid, include_last_message, false)
    }

    pub fn get_chat_with_lock(
        &self,
        chat_jid: &str,
        include_last_message: bool,
        include_locked: bool,
    ) -> AppResult<Option<ChatSummary>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let select_last = if include_last_message {
            "lm.content, COALESCE(lm_s.pn_jid, lm.sender), lm.is_from_me, COALESCE(lm.timestamp, c.last_message_time)"
        } else {
            "NULL, NULL, NULL, COALESCE(lm.timestamp, c.last_message_time)"
        };

        let lock_clause = if include_locked {
            String::new()
        } else {
            format!(" AND {CHAT_NOT_LOCKED_PREDICATE}")
        };

        let sql = format!(
            r#"
            SELECT
                c.jid,
                {CHAT_DISPLAY_NAME_EXPR} AS display_name,
                c.is_group,
                {select_last},
                {CHAT_STATE_SELECT_COLS}
            FROM chats c
            LEFT JOIN lid_mappings lidm ON c.jid = lidm.lid
            LEFT JOIN chats cp ON lidm.pn_jid = cp.jid
            LEFT JOIN contacts ct_direct ON c.jid = ct_direct.jid
            LEFT JOIN contacts ct ON lidm.pn_jid = ct.jid
            LEFT JOIN messages lm ON lm.rowid = (
                SELECT m2.rowid
                FROM messages m2
                WHERE m2.chat_jid = c.jid
                ORDER BY m2.timestamp DESC
                LIMIT 1
            )
            LEFT JOIN lid_mappings lm_s ON lm.sender = lm_s.lid
            WHERE (c.jid = ?1 OR lidm.pn_jid = ?1 OR c.jid IN (SELECT pn_jid FROM lid_mappings WHERE lid = ?1)){lock_clause}
            LIMIT 1
            "#
        );

        conn.query_row(&sql, [chat_jid.trim()], map_chat_row)
            .optional()
            .map_err(AppError::from)
    }

    pub fn get_direct_chat_by_contact(&self, phone_number: &str) -> AppResult<Option<ChatSummary>> {
        self.get_direct_chat_by_contact_with_lock(phone_number, false)
    }

    pub fn get_direct_chat_by_contact_with_lock(
        &self,
        phone_number: &str,
        include_locked: bool,
    ) -> AppResult<Option<ChatSummary>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let digits = phone_number.trim().trim_start_matches('+');
        if digits.is_empty() {
            return Err(AppError::Validation(
                "sender_phone_number must not be empty".to_string(),
            ));
        }
        let like_pattern = format!("%{digits}%");

        let lock_clause = if include_locked {
            String::new()
        } else {
            format!(" AND {CHAT_NOT_LOCKED_PREDICATE}")
        };

        let sql = format!(
            r#"
            SELECT
                c.jid,
                {CHAT_DISPLAY_NAME_EXPR} AS display_name,
                c.is_group,
                lm.content,
                COALESCE(lm_s.pn_jid, lm.sender),
                lm.is_from_me,
                COALESCE(lm.timestamp, c.last_message_time),
                {CHAT_STATE_SELECT_COLS}
            FROM chats c
            LEFT JOIN lid_mappings lidm ON c.jid = lidm.lid
            LEFT JOIN chats cp ON lidm.pn_jid = cp.jid
            LEFT JOIN contacts ct_direct ON c.jid = ct_direct.jid
            LEFT JOIN contacts ct ON lidm.pn_jid = ct.jid
            LEFT JOIN messages lm ON lm.rowid = (
                SELECT m2.rowid
                FROM messages m2
                WHERE m2.chat_jid = c.jid
                ORDER BY m2.timestamp DESC
                LIMIT 1
            )
            LEFT JOIN lid_mappings lm_s ON lm.sender = lm_s.lid
            WHERE c.is_group = 0 AND (c.jid LIKE ?1 OR COALESCE(lidm.pn_jid, '') LIKE ?1){lock_clause}
            LIMIT 1
            "#
        );

        conn.query_row(&sql, [like_pattern], map_chat_row)
            .optional()
            .map_err(AppError::from)
    }

    pub fn get_contact_chats(
        &self,
        jid: &str,
        limit: usize,
        page: usize,
    ) -> AppResult<Vec<ChatSummary>> {
        self.get_contact_chats_scoped_with_lock(jid, limit, page, None, false)
    }

    pub fn get_contact_chats_scoped(
        &self,
        jid: &str,
        limit: usize,
        page: usize,
        allowed_chats: Option<&HashSet<String>>,
    ) -> AppResult<Vec<ChatSummary>> {
        self.get_contact_chats_scoped_with_lock(jid, limit, page, allowed_chats, false)
    }

    pub fn get_contact_chats_scoped_with_lock(
        &self,
        jid: &str,
        limit: usize,
        page: usize,
        allowed_chats: Option<&HashSet<String>>,
        include_locked: bool,
    ) -> AppResult<Vec<ChatSummary>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let limit = limit.clamp(1, 200) as i64;
        let offset = (page.saturating_mul(limit as usize)) as i64;
        let target = jid.trim();

        let mut params_vec: Vec<Value> = vec![
            Value::Text(target.to_string()),
            Value::Text(target.to_string()),
            Value::Text(target.to_string()),
            Value::Text(target.to_string()),
        ];

        let scope_clause = if let Some(allowed) = allowed_chats {
            let expanded = expand_allowed_jids(&conn, allowed)?;
            if expanded.is_empty() {
                return Ok(Vec::new());
            }
            let placeholders = vec!["?"; expanded.len()].join(", ");
            for item in expanded {
                params_vec.push(Value::Text(item));
            }
            format!(" AND c.jid IN ({placeholders})")
        } else {
            String::new()
        };

        let lock_clause = if include_locked {
            String::new()
        } else {
            format!(" AND {CHAT_NOT_LOCKED_PREDICATE}")
        };

        params_vec.push(Value::Integer(limit));
        params_vec.push(Value::Integer(offset));

        let sql = format!(
            r#"
            SELECT DISTINCT
                c.jid,
                {CHAT_DISPLAY_NAME_EXPR} AS display_name,
                c.is_group,
                lm.content,
                COALESCE(lm_s.pn_jid, lm.sender),
                lm.is_from_me,
                COALESCE(lm.timestamp, c.last_message_time) AS sort_ts,
                {CHAT_STATE_SELECT_COLS}
            FROM chats c
            LEFT JOIN lid_mappings lidm ON c.jid = lidm.lid
            LEFT JOIN chats cp ON lidm.pn_jid = cp.jid
            LEFT JOIN contacts ct_direct ON c.jid = ct_direct.jid
            LEFT JOIN contacts ct ON lidm.pn_jid = ct.jid
            LEFT JOIN messages m ON m.chat_jid = c.jid
            LEFT JOIN lid_mappings ms ON m.sender = ms.lid
            LEFT JOIN messages lm ON lm.rowid = (
                SELECT m2.rowid
                FROM messages m2
                WHERE m2.chat_jid = c.jid
                ORDER BY m2.timestamp DESC
                LIMIT 1
            )
            LEFT JOIN lid_mappings lm_s ON lm.sender = lm_s.lid
            WHERE (c.jid = ? OR lidm.pn_jid = ? OR m.sender = ? OR ms.pn_jid = ?){scope_clause}{lock_clause}
            ORDER BY COALESCE(sort_ts, 0) DESC
            LIMIT ? OFFSET ?
            "#
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), map_chat_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(AppError::from)
    }

    pub fn get_last_interaction(&self, jid: &str) -> AppResult<Option<MessageRecord>> {
        self.get_last_interaction_with_lock(jid, false)
    }

    pub fn get_last_interaction_with_lock(
        &self,
        jid: &str,
        include_locked: bool,
    ) -> AppResult<Option<MessageRecord>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let variants = expand_single_jid(&conn, jid)?;
        if variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; variants.len()].join(", ");
        let lock_clause = if include_locked {
            String::new()
        } else {
            format!(" AND {MSG_NOT_LOCKED_PREDICATE}")
        };
        let sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE (m.sender IN ({ph}) OR m.chat_jid IN ({ph})){lock_clause}
            ORDER BY m.timestamp DESC
            LIMIT 1
            "#
        );

        let mut params_vec = Vec::with_capacity(variants.len() * 2);
        for v in &variants {
            params_vec.push(Value::Text(v.clone()));
        }
        for v in variants {
            params_vec.push(Value::Text(v));
        }

        let mut msg = conn
            .query_row(&sql, params_from_iter(params_vec), map_message_row)
            .optional()?;
        if let Some(ref mut m) = msg {
            let slice = std::slice::from_mut(m);
            attach_reactions(&conn, slice)?;
        }
        Ok(msg)
    }

    pub fn get_message_context(
        &self,
        message_id: &str,
        before: usize,
        after: usize,
    ) -> AppResult<MessageContext> {
        self.get_message_context_scoped_with_lock(message_id, before, after, None, None, false)
    }

    pub fn get_message_context_scoped(
        &self,
        message_id: &str,
        before: usize,
        after: usize,
        chat_jid: Option<&str>,
        allowed_chats: Option<&HashSet<String>>,
    ) -> AppResult<MessageContext> {
        self.get_message_context_scoped_with_lock(
            message_id,
            before,
            after,
            chat_jid,
            allowed_chats,
            false,
        )
    }

    pub fn get_message_context_scoped_with_lock(
        &self,
        message_id: &str,
        before: usize,
        after: usize,
        chat_jid: Option<&str>,
        allowed_chats: Option<&HashSet<String>>,
        include_locked: bool,
    ) -> AppResult<MessageContext> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let mut wheres = vec!["m.id = ?".to_string()];
        let mut params_vec = vec![Value::Text(message_id.trim().to_string())];

        if !include_locked {
            wheres.push(MSG_NOT_LOCKED_PREDICATE.to_string());
        }

        if let Some(cj) = chat_jid.map(str::trim).filter(|s| !s.is_empty()) {
            let chat_variants = expand_single_jid(&conn, cj)?;
            if chat_variants.is_empty() {
                return Err(AppError::NotFound(format!(
                    "message '{message_id}' not found"
                )));
            }
            let ph = vec!["?"; chat_variants.len()].join(", ");
            wheres.push(format!("m.chat_jid IN ({ph})"));
            for v in chat_variants {
                params_vec.push(Value::Text(v));
            }
        }

        if let Some(allowed) = allowed_chats {
            let expanded = expand_allowed_jids(&conn, allowed)?;
            if expanded.is_empty() {
                return Err(AppError::Validation(format!(
                    "message '{message_id}' is not in the configured --allow-chats allowlist"
                )));
            }
            let ph = vec!["?"; expanded.len()].join(", ");
            wheres.push(format!("m.chat_jid IN ({ph})"));
            for v in expanded {
                params_vec.push(Value::Text(v));
            }
        }

        let target_sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE {}
            LIMIT 1
            "#,
            wheres.join(" AND ")
        );

        let mut target = conn
            .query_row(&target_sql, params_from_iter(params_vec), map_message_row)
            .optional()?
            .ok_or_else(|| AppError::NotFound(format!("message '{message_id}' not found")))?;

        let target_ts = target.timestamp.timestamp();

        let before_sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE m.chat_jid = ?1 AND (m.timestamp < ?2 OR (m.timestamp = ?2 AND m.id < ?3))
            ORDER BY m.timestamp DESC, m.id DESC
            LIMIT ?4
            "#
        );

        let mut before_stmt = conn.prepare(&before_sql)?;
        let mut before_msgs: Vec<MessageRecord> = before_stmt
            .query_map(
                params![
                    target.chat_jid,
                    target_ts,
                    target.id,
                    before.min(100) as i64
                ],
                map_message_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        before_msgs.reverse();

        let after_sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE m.chat_jid = ?1 AND (m.timestamp > ?2 OR (m.timestamp = ?2 AND m.id > ?3))
            ORDER BY m.timestamp ASC, m.id ASC
            LIMIT ?4
            "#
        );

        let mut after_stmt = conn.prepare(&after_sql)?;
        let mut after_msgs: Vec<MessageRecord> = after_stmt
            .query_map(
                params![target.chat_jid, target_ts, target.id, after.min(100) as i64],
                map_message_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;

        drop(before_stmt);
        drop(after_stmt);

        attach_reactions(&conn, std::slice::from_mut(&mut target))?;
        attach_reactions(&conn, &mut before_msgs)?;
        attach_reactions(&conn, &mut after_msgs)?;

        Ok(MessageContext {
            message: target,
            before: before_msgs,
            after: after_msgs,
        })
    }

    pub fn get_message_by_id_and_chat(
        &self,
        message_id: &str,
        chat_jid: &str,
    ) -> AppResult<Option<MessageRecord>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE m.id = ? AND m.chat_jid IN ({ph})
            LIMIT 1
            "#
        );
        let mut params_vec = Vec::with_capacity(1 + chat_variants.len());
        params_vec.push(Value::Text(message_id.trim().to_string()));
        for c in chat_variants {
            params_vec.push(Value::Text(c));
        }

        let mut msg = conn
            .query_row(&sql, params_from_iter(params_vec), map_message_row)
            .optional()?;
        if let Some(ref mut m) = msg {
            attach_reactions(&conn, std::slice::from_mut(m))?;
        }
        Ok(msg)
    }

    /// Returns the oldest persisted message in `chat_jid`, used for on-demand history backfill.
    pub fn get_oldest_message_in_chat(&self, chat_jid: &str) -> AppResult<Option<MessageRecord>> {
        let conn = self.conn.lock().expect("sqlite store lock poisoned");
        let chat_variants = expand_single_jid(&conn, chat_jid)?;
        if chat_variants.is_empty() {
            return Ok(None);
        }
        let ph = vec!["?"; chat_variants.len()].join(", ");
        let sql = format!(
            r#"
            {BASE_MESSAGE_SELECT}
            WHERE m.chat_jid IN ({ph})
            ORDER BY m.timestamp ASC, m.id ASC
            LIMIT 1
            "#
        );
        conn.query_row(&sql, params_from_iter(chat_variants), map_message_row)
            .optional()
            .map_err(AppError::from)
    }
}

fn expand_single_jid(conn: &Connection, raw_jid: &str) -> AppResult<Vec<String>> {
    let trimmed = raw_jid.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut set = HashSet::with_capacity(1);
    set.insert(trimmed.to_string());
    expand_allowed_jids(conn, &set)
}

fn expand_allowed_jids(conn: &Connection, allowed: &HashSet<String>) -> AppResult<Vec<String>> {
    if allowed.is_empty() {
        return Ok(Vec::new());
    }

    let mut expanded = BTreeSet::new();
    for raw in allowed {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            expanded.insert(trimmed.to_string());
            if let Ok(norm) = normalize_recipient(trimmed) {
                expanded.insert(norm);
            }
        }
    }
    if expanded.is_empty() {
        return Ok(Vec::new());
    }

    let seeds: Vec<String> = expanded.iter().cloned().collect();
    let placeholders = vec!["?"; seeds.len()].join(", ");

    let sql_lid = format!("SELECT lid FROM lid_mappings WHERE pn_jid IN ({placeholders})");
    {
        let mut stmt = conn.prepare(&sql_lid)?;
        let rows = stmt.query_map(params_from_iter(seeds.iter()), |r| r.get::<_, String>(0))?;
        for lid in rows {
            let lid = lid?;
            if !lid.trim().is_empty() {
                expanded.insert(lid);
            }
        }
    }

    let sql_pn = format!("SELECT pn_jid FROM lid_mappings WHERE lid IN ({placeholders})");
    {
        let mut stmt = conn.prepare(&sql_pn)?;
        let rows = stmt.query_map(params_from_iter(seeds.iter()), |r| r.get::<_, String>(0))?;
        for pn in rows {
            let pn = pn?;
            if !pn.trim().is_empty() {
                expanded.insert(pn);
            }
        }
    }

    Ok(expanded.into_iter().collect())
}

fn attach_reactions(conn: &Connection, records: &mut [MessageRecord]) -> AppResult<()> {
    if records.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(
        r#"
        SELECT COALESCE(lm.pn_jid, r.sender), r.emoji, r.timestamp
        FROM reactions r
        LEFT JOIN lid_mappings lm ON r.sender = lm.lid
        WHERE r.chat_jid = ?1 AND r.message_id = ?2
        ORDER BY r.timestamp ASC
        "#,
    )?;

    let mut cache: HashMap<(String, String), Vec<ReactionRecord>> = HashMap::new();
    for rec in records.iter_mut() {
        let key = (rec.chat_jid.clone(), rec.id.clone());
        if let Some(existing) = cache.get(&key) {
            rec.reactions = existing.clone();
            continue;
        }
        let list: Vec<ReactionRecord> = stmt
            .query_map(params![rec.chat_jid, rec.id], |row| {
                let ts: i64 = row.get(2)?;
                Ok(ReactionRecord {
                    sender: row.get(0)?,
                    emoji: row.get(1)?,
                    timestamp: ts_to_utc(ts),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        cache.insert(key, list.clone());
        rec.reactions = list;
    }
    Ok(())
}

/// Safely quotes search tokens for SQLite FTS5 (`"term1" "term2"`).
/// Returns `None` if the query has no alphanumeric characters (fallback to `LIKE`).
fn build_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter(|t| t.chars().any(|c| c.is_alphanumeric()))
        .map(|t| {
            let escaped = t.replace('"', "\"\"");
            format!("\"{escaped}\"")
        })
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

fn ts_to_utc(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(secs, 0).single().unwrap_or_else(Utc::now)
}

fn map_message_row(row: &Row<'_>) -> rusqlite::Result<MessageRecord> {
    let ts_secs: i64 = row.get(6)?;
    let is_from_me: i64 = row.get(7)?;
    let is_edited: i64 = row.get(12)?;
    let is_deleted: i64 = row.get(13)?;
    let is_forwarded: i64 = row.get(14)?;
    let is_starred: i64 = row.get(15)?;
    let file_length: Option<i64> = row.get(21)?;

    Ok(MessageRecord {
        id: row.get(0)?,
        chat_jid: row.get(1)?,
        sender: row.get(2)?,
        sender_name: row.get(3)?,
        chat_name: row.get(4)?,
        content: row.get(5)?,
        timestamp: ts_to_utc(ts_secs),
        is_from_me: is_from_me != 0,
        media_type: row.get(8)?,
        filename: row.get(9)?,
        mime_type: row.get(10)?,
        quoted_message_id: row.get(11)?,
        is_edited: is_edited != 0,
        is_deleted: is_deleted != 0,
        is_forwarded: is_forwarded != 0,
        is_starred: is_starred != 0,
        reactions: Vec::new(),
        direct_path: row.get(16)?,
        media_url: row.get(17)?,
        media_key: row.get(18)?,
        file_sha256: row.get(19)?,
        file_enc_sha256: row.get(20)?,
        file_length: file_length.and_then(|v| u64::try_from(v).ok()),
    })
}

fn map_chat_row(row: &Row<'_>) -> rusqlite::Result<ChatSummary> {
    let is_group: i64 = row.get(2)?;
    let last_is_from_me: Option<i64> = row.get(5)?;
    let last_ts: Option<i64> = row.get(6)?;
    let unread_count: i64 = row.get(7)?;
    let marked_as_unread: i64 = row.get(8)?;
    let is_archived: i64 = row.get(9)?;
    let is_pinned: i64 = row.get(10)?;
    let mute_until: Option<i64> = row.get(11)?;
    let is_locked: i64 = row.get(12)?;

    Ok(ChatSummary {
        jid: row.get(0)?,
        name: row.get(1)?,
        is_group: is_group != 0,
        last_message: row.get(3)?,
        last_sender: row.get(4)?,
        last_is_from_me: last_is_from_me.map(|v| v != 0),
        last_message_time: last_ts.map(ts_to_utc),
        unread_count: u32::try_from(unread_count.max(0)).unwrap_or(0),
        marked_as_unread: marked_as_unread != 0,
        is_archived: is_archived != 0,
        is_pinned: is_pinned != 0,
        mute_until: mute_until.filter(|&v| v > 0).map(ts_to_utc),
        is_locked: is_locked != 0,
    })
}
