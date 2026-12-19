use std::collections::BTreeSet;

use chrono::Utc;
use rusqlite::{OptionalExtension, params, params_from_iter, types::Value};

use super::SqliteMessageStore;
use super::types::{UpsertContact, expand_single_jid};
use crate::domain::jid::{extract_phone, normalize_recipient};
use crate::domain::models::ContactRecord;
use crate::error::{AppError, AppResult};

impl SqliteMessageStore {
    pub fn upsert_contact(&self, contact: UpsertContact<'_>) -> AppResult<()> {
        let conn = self.write_conn()?;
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
        let mut conn = self.write_conn()?;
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
    pub fn resolve_lid_to_pn(&self, jid: &str) -> AppResult<String> {
        let conn = self.read_conn()?;
        let resolved: Option<String> = conn
            .query_row(
                "SELECT pn_jid FROM lid_mappings WHERE lid = ?1 LIMIT 1",
                [jid.trim()],
                |r| r.get(0),
            )
            .optional()?;
        Ok(resolved.unwrap_or_else(|| jid.trim().to_string()))
    }

    /// Resolves a 1:1 recipient JID (`@s.whatsapp.net` or `@lid`) to its canonical chat JID using
    /// `lid_mappings` and existing `chats` rows, preventing duplicate PN/LID chat threads on sends.
    ///
    /// Preference order for 1:1 chats:
    /// 1. An existing `@lid` chat row in `chats` (most recently active first).
    /// 2. Any other existing equivalent chat row in `chats` (most recently active first).
    /// 3. A mapped `@lid` from `lid_mappings` when no chat row exists yet.
    /// 4. The normalized input JID itself.
    pub fn resolve_canonical_chat_jid(&self, raw_jid: &str) -> AppResult<String> {
        let norm = normalize_recipient(raw_jid)?;
        if !norm.ends_with("@s.whatsapp.net") && !norm.ends_with("@lid") {
            return Ok(norm);
        }

        let conn = self.read_conn()?;
        let variants = expand_single_jid(&conn, &norm)?;
        if variants.len() <= 1 {
            return Ok(norm);
        }

        let placeholders = vec!["?"; variants.len()].join(", ");
        let sql = format!(
            "SELECT jid FROM chats WHERE jid IN ({placeholders}) \
             ORDER BY CASE WHEN jid LIKE '%@lid' THEN 0 ELSE 1 END, \
                      COALESCE(last_message_time, 0) DESC \
             LIMIT 1"
        );
        let params_vec: Vec<Value> = variants.iter().cloned().map(Value::Text).collect();
        if let Some(existing) = conn
            .query_row(&sql, params_from_iter(params_vec), |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            return Ok(existing);
        }

        if let Some(mapped_lid) = variants.into_iter().find(|v| v.ends_with("@lid")) {
            return Ok(mapped_lid);
        }

        Ok(norm)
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

        let Ok(conn) = self.read_conn() else {
            return vec![raw_jid.trim().to_string()];
        };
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

    pub fn search_contacts(&self, query: &str) -> AppResult<Vec<ContactRecord>> {
        self.search_contacts_with_lock(query, false)
    }

    pub fn search_contacts_with_lock(
        &self,
        query: &str,
        include_locked: bool,
    ) -> AppResult<Vec<ContactRecord>> {
        let conn = self.read_conn()?;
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
}
