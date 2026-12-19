use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use super::SqliteMessageStore;
use crate::domain::jid::{extract_phone, normalize_recipient};
use crate::error::AppResult;

impl SqliteMessageStore {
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

    /// Reads our own bare `@lid` JID (device suffix stripped) from `session.db`'s `device` table.
    pub fn read_own_lid_from_session_db(session_db_path: &Path) -> Option<String> {
        if !session_db_path.exists() {
            return None;
        }
        let s_conn = Connection::open_with_flags(
            session_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .ok()?;
        let _ = s_conn.busy_timeout(std::time::Duration::from_millis(1000));
        let lid: Option<String> = s_conn
            .query_row("SELECT lid FROM device ORDER BY id ASC LIMIT 1", [], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten();
        lid.and_then(|raw| {
            let trimmed = raw.trim();
            let user_part = trimmed
                .split('@')
                .next()
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .trim();
            if user_part.is_empty() || !user_part.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Some(format!("{user_part}@lid"))
        })
    }

    /// Reads WhatsApp Web protocol version freshness and stuck E2EE retry count (`base_keys`)
    /// from `session.db` in read-only mode for `/api/health` and `doctor` diagnostics.
    pub fn read_session_health_from_session_db(
        session_db_path: &Path,
    ) -> crate::domain::protocol::SessionHealthInfo {
        let mut info = crate::domain::protocol::SessionHealthInfo::default();
        if !session_db_path.exists() {
            return info;
        }
        let Ok(s_conn) = Connection::open_with_flags(
            session_db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            return info;
        };
        let _ = s_conn.busy_timeout(std::time::Duration::from_millis(1000));

        if let Ok(Some((primary, secondary, tertiary, fetched_ms))) = s_conn
            .query_row(
                "SELECT app_version_primary, app_version_secondary, app_version_tertiary, app_version_last_fetched_ms \
                 FROM device ORDER BY id ASC LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                },
            )
            .optional()
        {
            if let (Some(p), Some(s), Some(t)) = (primary, secondary, tertiary)
                && p > 0
            {
                info.wa_app_version = Some(format!("{p}.{s}.{t}"));
            }
            if let Some(ms) = fetched_ms
                && ms > 0
            {
                info.wa_version_fetched_at = chrono::DateTime::from_timestamp_millis(ms);
            }
        }

        if let Ok(cnt) =
            s_conn.query_row("SELECT COUNT(*) FROM base_keys", [], |r| r.get::<_, i64>(0))
        {
            info.pending_e2ee_retries = u64::try_from(cnt.max(0)).unwrap_or(0);
        }

        info
    }
}
