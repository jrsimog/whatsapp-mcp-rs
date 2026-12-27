//! Local SQLite WAL conversation intelligence: unanswered triage, per-chat analytics,
//! chronological transcript export, fuzzy accent-insensitive contact matching, and quote lookup.

mod analytics;
mod unanswered;

use rusqlite::OptionalExtension;

use super::SqliteMessageStore;
use super::types::expand_single_jid;
use crate::domain::models::ContactRecord;
use crate::domain::text::normalize_for_search;
use crate::error::AppResult;

const RESOLVE_CONTACT_NAME_SQL: &str = r#"
SELECT COALESCE(NULLIF(full_name, ''), NULLIF(push_name, '')) AS n
FROM contacts
WHERE jid IN (SELECT value FROM json_each(?1))
    AND COALESCE(NULLIF(full_name, ''), NULLIF(push_name, '')) IS NOT NULL
LIMIT 1
"#;

const RESOLVE_CHAT_NAME_SQL: &str = r#"
SELECT name
FROM chats
WHERE jid IN (SELECT value FROM json_each(?1))
    AND NULLIF(name, '') IS NOT NULL
LIMIT 1
"#;

const FIND_QUOTED_CHATS_SQL: &str = "SELECT DISTINCT chat_jid FROM messages WHERE id = ?1";

const LIST_FUZZY_CONTACT_CANDIDATES_SQL: &str = r#"
SELECT COALESCE(lm.pn_jid, c.jid) AS resolved_jid,
       COALESCE(NULLIF(lm.phone, ''), c.phone) AS resolved_phone,
       COALESCE(NULLIF(c.full_name, ''), NULLIF(c.push_name, ''), NULLIF(cpn.full_name, ''), cpn.push_name) AS display_name
FROM contacts c
LEFT JOIN lid_mappings lm ON c.jid = lm.lid
LEFT JOIN contacts cpn ON lm.pn_jid = cpn.jid
LEFT JOIN chats ch_c ON c.jid = ch_c.jid
LEFT JOIN chats ch_cpn ON lm.pn_jid = ch_cpn.jid
WHERE (?1 = 1 OR (
    COALESCE(ch_c.is_locked, 0) = 0
    AND COALESCE(ch_cpn.is_locked, 0) = 0
    AND NOT EXISTS (
        SELECT 1 FROM lid_mappings lm_lk
        JOIN chats c_lk ON c_lk.jid = lm_lk.lid
        WHERE lm_lk.pn_jid = COALESCE(lm.pn_jid, c.jid) AND c_lk.is_locked = 1
    )
))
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
  AND (?1 = 1 OR (
      COALESCE(ch.is_locked, 0) = 0
      AND NOT EXISTS (
          SELECT 1 FROM lid_mappings lm_lk
          JOIN chats c_lk ON c_lk.jid = lm_lk.lid
          WHERE lm_lk.pn_jid = ch.jid AND c_lk.is_locked = 1
      )
  ))
ORDER BY display_name ASC, resolved_jid ASC
LIMIT 10000
"#;

impl SqliteMessageStore {
    /// Resolves the best human-readable display name for `raw_jid` while respecting locked-chat visibility.
    pub fn resolve_display_name(&self, raw_jid: &str, include_locked: bool) -> Option<String> {
        if !include_locked && self.is_chat_locked(raw_jid).unwrap_or(true) {
            return None;
        }
        let conn = self.read_conn().ok()?;
        let variants = expand_single_jid(&conn, raw_jid).ok()?;
        if variants.is_empty() {
            return None;
        }
        let variants_json = serde_json::to_string(&variants).ok()?;
        if let Ok(Some(name)) = conn
            .prepare_cached(RESOLVE_CONTACT_NAME_SQL)
            .ok()?
            .query_row([&variants_json], |r| r.get::<_, String>(0))
            .optional()
            && !name.trim().is_empty()
        {
            return Some(name);
        }
        conn.prepare_cached(RESOLVE_CHAT_NAME_SQL)
            .ok()?
            .query_row([&variants_json], |r| r.get::<_, String>(0))
            .optional()
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
    }

    /// Returns all known chat JIDs (and their `LID <-> PN` equivalents) containing `message_id`,
    /// along with whether any matching chat is currently marked locked.
    pub fn find_quoted_message_chats(&self, message_id: &str) -> AppResult<(Vec<String>, bool)> {
        let trimmed = message_id.trim();
        if trimmed.is_empty() {
            return Ok((Vec::new(), false));
        }
        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(FIND_QUOTED_CHATS_SQL)?;
        let raw_chats: Vec<String> = stmt
            .query_map([trimmed], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        drop(conn);

        let mut expanded = Vec::new();
        let mut any_locked = false;
        for c in raw_chats {
            if self.is_chat_locked(&c).unwrap_or(true) {
                any_locked = true;
            }
            for eq in self.resolve_jid_equivalents(&c) {
                if !expanded.contains(&eq) {
                    expanded.push(eq);
                }
            }
        }
        Ok((expanded, any_locked))
    }

    /// Searches contacts with exact SQLite matching first and falls back to accent-insensitive
    /// multi-token fuzzy matching across visible contacts and direct chats.
    pub fn search_contacts_fuzzy(
        &self,
        query: &str,
        include_locked: bool,
    ) -> AppResult<Vec<ContactRecord>> {
        let exact = self.search_contacts_with_lock(query, include_locked)?;
        let q_trim = query.trim();
        if q_trim.is_empty() || !exact.is_empty() {
            return Ok(exact);
        }

        let norm_q = normalize_for_search(q_trim);
        let tokens: Vec<&str> = norm_q.split_whitespace().collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let conn = self.read_conn()?;
        let mut stmt = conn.prepare_cached(LIST_FUZZY_CONTACT_CANDIDATES_SQL)?;
        let all_candidates: Vec<ContactRecord> = stmt
            .query_map([i64::from(include_locked)], |row| {
                Ok(ContactRecord {
                    jid: row.get(0)?,
                    phone_number: row.get(1)?,
                    name: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut scored: Vec<(u32, ContactRecord)> = Vec::new();
        for rec in all_candidates {
            let hay = normalize_for_search(&format!(
                "{} {} {}",
                rec.name.as_deref().unwrap_or(""),
                rec.phone_number,
                rec.jid
            ));
            let matched = tokens
                .iter()
                .filter(|t| hay.contains(**t) || is_subsequence(t, &hay))
                .count();
            if matched == tokens.len() {
                let exact_tok = tokens.iter().filter(|t| hay.contains(**t)).count() as u32;
                let score = 50 + exact_tok * 25;
                scored.push((score, rec));
            }
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.jid.cmp(&b.1.jid)));
        scored.truncate(25);
        Ok(scored.into_iter().map(|(_, r)| r).collect())
    }
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    if needle.len() < 3 {
        return false;
    }
    let mut chars = needle.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::sqlite::{UpsertChat, UpsertContact, UpsertMessage};
    use chrono::{Duration, Utc};

    #[test]
    fn computes_unanswered_triage_analytics_fuzzy_contacts_and_export() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteMessageStore::open(&dir.path().join("intel.db")).unwrap();
        let now = Utc::now();

        store
            .upsert_contact(UpsertContact {
                jid: "56911112222@s.whatsapp.net",
                phone: "56911112222",
                push_name: Some("José"),
                full_name: Some("José Ramón Simó"),
            })
            .unwrap();
        store
            .upsert_chat(UpsertChat {
                jid: "56911112222@s.whatsapp.net",
                name: Some("José Ramón Simó"),
                last_message_time: Some(now),
            })
            .unwrap();

        let fuzzy = store.search_contacts_fuzzy("jose simo", false).unwrap();
        assert_eq!(fuzzy.len(), 1);
        assert_eq!(fuzzy[0].jid, "56911112222@s.whatsapp.net");

        store
            .upsert_message(&UpsertMessage {
                id: "m1".to_string(),
                chat_jid: "56911112222@s.whatsapp.net".to_string(),
                chat_name: None,
                sender: "56911112222@s.whatsapp.net".to_string(),
                content: "¿Revisaste el contrato?".to_string(),
                timestamp: now - Duration::minutes(40),
                is_from_me: false,
                media_type: None,
                filename: None,
                mime_type: None,
                quoted_message_id: None,
                is_edited: false,
                is_deleted: false,
                is_forwarded: false,
                direct_path: None,
                media_url: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
                sticker_audio: None,
            })
            .unwrap();
        store
            .upsert_message(&UpsertMessage {
                id: "m2".to_string(),
                chat_jid: "56911112222@s.whatsapp.net".to_string(),
                chat_name: None,
                sender: "me".to_string(),
                content: "Sí, te envío comentarios".to_string(),
                timestamp: now - Duration::minutes(38),
                is_from_me: true,
                media_type: None,
                filename: None,
                mime_type: None,
                quoted_message_id: Some("m1".to_string()),
                is_edited: false,
                is_deleted: false,
                is_forwarded: false,
                direct_path: None,
                media_url: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
                sticker_audio: None,
            })
            .unwrap();
        store
            .upsert_message(&UpsertMessage {
                id: "m3".to_string(),
                chat_jid: "56911112222@s.whatsapp.net".to_string(),
                chat_name: None,
                sender: "56911112222@s.whatsapp.net".to_string(),
                content: "Perfecto, quedo atento al PDF".to_string(),
                timestamp: now - Duration::minutes(25),
                is_from_me: false,
                media_type: Some("document".to_string()),
                filename: Some("borrador.pdf".to_string()),
                mime_type: Some("application/pdf".to_string()),
                quoted_message_id: None,
                is_edited: false,
                is_deleted: false,
                is_forwarded: false,
                direct_path: None,
                media_url: None,
                media_key: None,
                file_sha256: None,
                file_enc_sha256: None,
                file_length: None,
                sticker_audio: None,
            })
            .unwrap();

        let unanswered = store
            .list_unanswered_chats(5, true, true, 20, None, false)
            .unwrap();
        assert_eq!(unanswered.len(), 1);
        assert_eq!(unanswered[0].chat_jid, "56911112222@s.whatsapp.net");
        assert!(unanswered[0].waiting_minutes >= 24);

        let analytics = store
            .get_chat_analytics("56911112222@s.whatsapp.net", Some(7), false)
            .unwrap();
        assert_eq!(analytics.total_messages, 3);
        assert_eq!(analytics.inbound_messages, 2);
        assert_eq!(analytics.outbound_messages, 1);
        assert_eq!(analytics.media_messages, 1);
        assert_eq!(analytics.avg_owner_reply_seconds, Some(120.0));

        let (_, exported, truncated) = store
            .export_chat_messages("56911112222@s.whatsapp.net", None, None, 10, false)
            .unwrap();
        assert!(!truncated);
        assert_eq!(exported.len(), 3);
        assert_eq!(exported[0].id, "m1");
        assert_eq!(exported[2].id, "m3");
    }
}
