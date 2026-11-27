use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use unicode_normalization::UnicodeNormalization;

use crate::error::AppResult;
use crate::models::*;
use crate::security;

use super::helpers::{
    decrypt_field_or_placeholder, extract_table_plain_text, load_blocks_conn, strip_mention_markup,
    truncate_snippet,
};
use super::Database;

impl Database {
    // ---------- High-Speed Triple FTS5 Search ----------

    pub fn search_objects(
        &self,
        space_id: &str,
        query: &str,
        limit: i64,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<SearchHit>> {
        let trimmed = query.trim();
        let lim = limit.clamp(1, 100);
        if trimmed.is_empty() {
            // Direct lightweight query (skips unnecessary tag/collection/backlink hydration!)
                let mut stmt = self.conn.prepare_cached(
                    "SELECT o.id, o.title, o.subtitle, o.type_id, ot.name, ot.icon, ot.color,
                            o.daily_date, o.excerpt, o.updated_at, o.is_confidential, ot.slug
                     FROM objects o
                     JOIN object_types ot ON ot.id = o.type_id
                     WHERE o.space_id = ?1 AND o.deleted_at IS NULL
                       AND NOT (o.is_confidential = 1 AND ot.slug = 'file')
                     ORDER BY o.updated_at DESC
                     LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![space_id, lim], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, String>(9)?,
                        r.get::<_, i64>(10)? != 0,
                        r.get::<_, String>(11)?,
                    ))
                })?;
                let mut hits = Vec::new();
                for r in rows {
                    let (id, raw_t, raw_s, type_id, type_name, type_icon, type_color, daily_date, excerpt, updated_at, is_conf, _slug) = r?;
                let title = if is_conf && raw_t.starts_with(security::ENCRYPTED_PREFIX) {
                    decrypt_field_or_placeholder(dek, &id, "title", &raw_t, "[Encrypted Object]")
                } else {
                    raw_t
                };
                let subtitle = if is_conf && raw_s.starts_with(security::ENCRYPTED_PREFIX) {
                    decrypt_field_or_placeholder(dek, &id, "subtitle", &raw_s, "")
                } else {
                    raw_s
                };
                hits.push(SearchHit {
                    object_id: id,
                    title,
                    subtitle,
                    type_id,
                    type_name,
                    type_icon,
                    type_color,
                    daily_date,
                    snippet: excerpt,
                    score: 0.0,
                    updated_at,
                });
            }
            return Ok(hits);
        }

        let mut hits: Vec<SearchHit> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        let clean_tokens: Vec<String> = trimmed
            .split_whitespace()
            .map(|t| t.replace('"', ""))
            .filter(|t| !t.is_empty())
            .collect();

        // 1. Trigram FTS5 (handles single or multi-word Japanese/CJK substrings when all tokens >= 3 chars, with snippets)
        if !clean_tokens.is_empty() && clean_tokens.iter().all(|t| t.chars().count() >= 3) {
            let fts_q = clean_tokens
                .iter()
                .map(|t| format!("\"{t}\""))
                .collect::<Vec<_>>()
                .join(" AND ");
            let mut stmt = self.conn.prepare_cached(
                "SELECT o.id, o.title, o.subtitle, o.type_id, ot.name, ot.icon, ot.color,
                        o.daily_date,
                        snippet(objects_fts_trigram, 4, '[', ']', '...', 18),
                        bm25(objects_fts_trigram, 0.0, 0.0, 10.0, 5.0, 1.0) AS rank,
                        o.updated_at, o.excerpt
                 FROM objects_fts_trigram
                 JOIN objects o ON o.rowid = objects_fts_trigram.rowid
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE objects_fts_trigram.space_id = ?1
                   AND o.deleted_at IS NULL
                   AND objects_fts_trigram MATCH ?2
                 ORDER BY rank ASC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![space_id, fts_q, lim], |row| {
                let snip: String = row.get(8)?;
                let excerpt: String = row.get(11)?;
                Ok(SearchHit {
                    object_id: row.get(0)?,
                    title: row.get(1)?,
                    subtitle: row.get(2)?,
                    type_id: row.get(3)?,
                    type_name: row.get(4)?,
                    type_icon: row.get(5)?,
                    type_color: row.get(6)?,
                    daily_date: row.get(7)?,
                    snippet: if snip.trim().is_empty() { excerpt } else { snip },
                    score: row.get(9)?,
                    updated_at: row.get(10)?,
                })
            })?;
            for r in rows {
                let hit = r?;
                if seen.insert(hit.object_id.clone()) {
                    hits.push(hit);
                }
            }
        }

        // 2. Unicode61 FTS5 prefix search (English/Latin words & multi-word queries)
        if (hits.len() as i64) < lim && !clean_tokens.is_empty() {
            let fts_q = clean_tokens
                .iter()
                .map(|t| format!("\"{t}\"*"))
                .collect::<Vec<_>>()
                .join(" AND ");
            let mut stmt = self.conn.prepare_cached(
                "SELECT o.id, o.title, o.subtitle, o.type_id, ot.name, ot.icon, ot.color,
                        o.daily_date,
                        snippet(objects_fts_unicode, 4, '[', ']', '...', 18),
                        bm25(objects_fts_unicode, 0.0, 0.0, 10.0, 5.0, 1.0) AS rank,
                        o.updated_at, o.excerpt
                 FROM objects_fts_unicode
                 JOIN objects o ON o.rowid = objects_fts_unicode.rowid
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE objects_fts_unicode.space_id = ?1
                   AND o.deleted_at IS NULL
                   AND objects_fts_unicode MATCH ?2
                 ORDER BY rank ASC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![space_id, fts_q, lim], |row| {
                let snip: String = row.get(8)?;
                let excerpt: String = row.get(11)?;
                Ok(SearchHit {
                    object_id: row.get(0)?,
                    title: row.get(1)?,
                    subtitle: row.get(2)?,
                    type_id: row.get(3)?,
                    type_name: row.get(4)?,
                    type_icon: row.get(5)?,
                    type_color: row.get(6)?,
                    daily_date: row.get(7)?,
                    snippet: if snip.trim().is_empty() { excerpt } else { snip },
                    score: row.get(9)?,
                    updated_at: row.get(10)?,
                })
            })?;
            for r in rows {
                let hit = r?;
                if seen.insert(hit.object_id.clone()) && (hits.len() as i64) < lim {
                    hits.push(hit);
                }
            }
        }

        // 3. NFKC Hex-Unigram FTS5: instant O(log N) search for 1-2 char Japanese, mixed multi-word
        // Japanese ("設計 暗号"), and full-width/half-width normalized queries ("１９９９９" == "19999").
        if (hits.len() as i64) < lim && !clean_tokens.is_empty() && trimmed.chars().count() <= 160 {
            let unigram_phrases: Vec<String> = clean_tokens
                .iter()
                .map(|t| to_unigram_hex(t))
                .filter(|h| !h.is_empty())
                .map(|h| format!("\"{h}\""))
                .collect();
            if !unigram_phrases.is_empty() {
                let fts_q = unigram_phrases.join(" AND ");
                let mut stmt = self.conn.prepare_cached(
                    "SELECT o.id, o.title, o.subtitle, o.type_id, ot.name, ot.icon, ot.color,
                            o.daily_date,
                            bm25(objects_fts_unigram, 0.0, 0.0, 10.0, 5.0, 1.0) AS rank,
                            o.updated_at, o.excerpt
                     FROM objects_fts_unigram
                     JOIN objects o ON o.rowid = objects_fts_unigram.rowid
                     JOIN object_types ot ON ot.id = o.type_id
                     WHERE objects_fts_unigram.space_id = ?1
                       AND o.deleted_at IS NULL
                       AND objects_fts_unigram MATCH ?2
                     ORDER BY rank ASC
                     LIMIT ?3",
                )?;
                let rows = stmt.query_map(params![space_id, fts_q, lim], |row| {
                    Ok(SearchHit {
                        object_id: row.get(0)?,
                        title: row.get(1)?,
                        subtitle: row.get(2)?,
                        type_id: row.get(3)?,
                        type_name: row.get(4)?,
                        type_icon: row.get(5)?,
                        type_color: row.get(6)?,
                        daily_date: row.get(7)?,
                        snippet: row.get(10)?,
                        score: row.get(8)?,
                        updated_at: row.get(9)?,
                    })
                })?;
                for r in rows {
                    let hit = r?;
                    if seen.insert(hit.object_id.clone()) && (hits.len() as i64) < lim {
                        hits.push(hit);
                    }
                }
            }
        }

        // 4. In-memory NFKC search over decrypted confidential objects when unlocked (indexed by idx_objects_confidential, skips hydration!)
        if let Some(key) = dek
            && (hits.len() as i64) < lim
            && !clean_tokens.is_empty()
        {
            let norm_tokens: Vec<String> = clean_tokens
                .iter()
                .map(|t| normalize_search_text(t))
                .collect();
            struct ConfSearchRow {
                oid: String,
                raw_t: String,
                raw_s: String,
                type_id: String,
                type_name: String,
                type_icon: String,
                type_color: String,
                daily_date: Option<String>,
                updated_at: String,
            }
            let conf_rows: Vec<ConfSearchRow> = {
                let mut stmt = self.conn.prepare_cached(
                    "SELECT o.id, o.title, o.subtitle, o.type_id, ot.name, ot.icon, ot.color,
                            o.daily_date, o.updated_at
                     FROM objects o
                     JOIN object_types ot ON ot.id = o.type_id
                     WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND o.is_confidential = 1
                       AND ot.slug != 'file'
                     ORDER BY o.updated_at DESC
                     LIMIT 500",
                )?;
                let rows = stmt.query_map(params![space_id], |r| {
                    Ok(ConfSearchRow {
                        oid: r.get(0)?,
                        raw_t: r.get(1)?,
                        raw_s: r.get(2)?,
                        type_id: r.get(3)?,
                        type_name: r.get(4)?,
                        type_icon: r.get(5)?,
                        type_color: r.get(6)?,
                        daily_date: r.get(7)?,
                        updated_at: r.get(8)?,
                    })
                })?;
                let mut v = Vec::new();
                for r in rows {
                    v.push(r?);
                }
                v
            };

            for ConfSearchRow {
                oid,
                raw_t,
                raw_s,
                type_id,
                type_name,
                type_icon,
                type_color,
                daily_date,
                updated_at,
            } in conf_rows
            {
                if (hits.len() as i64) >= lim {
                    break;
                }
                let title = decrypt_field_or_placeholder(Some(key), &oid, "title", &raw_t, "[Encrypted Object]");
                let subtitle = decrypt_field_or_placeholder(Some(key), &oid, "subtitle", &raw_s, "");
                let title_norm = normalize_search_text(&title);
                let sub_norm = normalize_search_text(&subtitle);
                let title_hit = norm_tokens.iter().all(|t| title_norm.contains(t));
                let sub_hit = norm_tokens.iter().all(|t| sub_norm.contains(t));
                let mut body_snip: Option<String> = None;
                if !title_hit && !sub_hit {
                    let blocks = self.load_blocks(&oid, Some(key))?;
                    let mut combined = String::new();
                    combined.push_str(&title_norm);
                    combined.push(' ');
                    combined.push_str(&sub_norm);
                    for b in &blocks {
                        let plain = strip_mention_markup(&b.content);
                        combined.push(' ');
                        combined.push_str(&normalize_search_text(&plain));
                        if let Some(details) = b.props.get("details").and_then(|v| v.as_str()) {
                            combined.push(' ');
                            combined.push_str(&normalize_search_text(details));
                        }
                    }
                    if norm_tokens.iter().all(|t| combined.contains(t)) {
                        for b in &blocks {
                            let plain = strip_mention_markup(&b.content);
                            let pn = normalize_search_text(&plain);
                            if norm_tokens.iter().any(|t| pn.contains(t)) {
                                body_snip = Some(truncate_snippet(&plain, 140));
                                break;
                            }
                            if let Some(details) = b.props.get("details").and_then(|v| v.as_str()) {
                                let dn = normalize_search_text(details);
                                if norm_tokens.iter().any(|t| dn.contains(t)) {
                                    body_snip = Some(truncate_snippet(details, 140));
                                    break;
                                }
                            }
                        }
                        if body_snip.is_none() {
                            body_snip = Some("[Encrypted — AES-256-GCM]".into());
                        }
                    }
                }
                if (title_hit || sub_hit || body_snip.is_some()) && seen.insert(oid.clone()) {
                    hits.push(SearchHit {
                        object_id: oid,
                        title,
                        subtitle,
                        type_id,
                        type_name,
                        type_icon,
                        type_color,
                        daily_date,
                        snippet: body_snip
                            .unwrap_or_else(|| "[Encrypted — AES-256-GCM]".into()),
                        score: if title_hit { -5.0 } else { -1.0 },
                        updated_at,
                    });
                }
            }
        }

        Ok(hits)
    }
}

/// NFKC-normalize and lowercase text for consistent CJK/full-width/half-width search matching.
pub fn normalize_search_text(text: &str) -> String {
    text.nfkc().flat_map(char::to_lowercase).collect()
}

/// Encode NFKC-normalized lowercased text into space-delimited lowercase hex Unicode scalars
/// for position-preserving O(log N) FTS5 unigram phrase matching (1-char, 2-char, and multi-word CJK).
pub fn to_unigram_hex(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(text.len() * 2);
    for ch in text.nfkc().flat_map(char::to_lowercase) {
        if ch.is_whitespace() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        let _ = write!(out, "{:x}", ch as u32);
    }
    out
}

pub(super) fn delete_object_fts_by_rowid_conn(conn: &Connection, rowid: i64) -> AppResult<()> {
    conn.prepare_cached("DELETE FROM objects_fts_trigram WHERE rowid = ?1")?
        .execute(params![rowid])?;
    conn.prepare_cached("DELETE FROM objects_fts_unicode WHERE rowid = ?1")?
        .execute(params![rowid])?;
    conn.prepare_cached("DELETE FROM objects_fts_unigram WHERE rowid = ?1")?
        .execute(params![rowid])?;
    Ok(())
}

pub(super) fn delete_object_fts_conn(conn: &Connection, object_id: &str) -> AppResult<()> {
    if let Some(rowid) = conn
        .prepare_cached("SELECT rowid FROM objects WHERE id = ?1")?
        .query_row(params![object_id], |r| r.get::<_, i64>(0))
        .optional()?
    {
        return delete_object_fts_by_rowid_conn(conn, rowid);
    }
    // Fallback only if object row was already removed before calling delete_object_fts_conn
    conn.prepare_cached("DELETE FROM objects_fts_trigram WHERE object_id = ?1")?
        .execute(params![object_id])?;
    conn.prepare_cached("DELETE FROM objects_fts_unicode WHERE object_id = ?1")?
        .execute(params![object_id])?;
    conn.prepare_cached("DELETE FROM objects_fts_unigram WHERE object_id = ?1")?
        .execute(params![object_id])?;
    Ok(())
}

pub(super) fn write_object_fts_conn(
    conn: &Connection,
    object_id: &str,
    space_id: &str,
    title: &str,
    subtitle: &str,
    body: &str,
    is_confidential: bool,
) -> AppResult<()> {
    let Some(rowid) = conn
        .prepare_cached("SELECT rowid FROM objects WHERE id = ?1")?
        .query_row(params![object_id], |r| r.get::<_, i64>(0))
        .optional()?
    else {
        return Ok(());
    };
    delete_object_fts_by_rowid_conn(conn, rowid)?;
    if is_confidential {
        // Never leak confidential titles, subtitles, or bodies into FTS5 indexes!
        return Ok(());
    }
    conn.prepare_cached(
        "INSERT INTO objects_fts_trigram (rowid, object_id, space_id, title, subtitle, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![rowid, object_id, space_id, title, subtitle, body])?;
    conn.prepare_cached(
        "INSERT INTO objects_fts_unicode (rowid, object_id, space_id, title, subtitle, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![rowid, object_id, space_id, title, subtitle, body])?;

    let uni_title = to_unigram_hex(title);
    let uni_sub = to_unigram_hex(subtitle);
    let uni_body = to_unigram_hex(body);
    conn.prepare_cached(
        "INSERT INTO objects_fts_unigram (rowid, object_id, space_id, title, subtitle, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?
    .execute(params![rowid, object_id, space_id, uni_title, uni_sub, uni_body])?;
    Ok(())
}

pub fn rebuild_object_fts_conn(
    conn: &Connection,
    object_id: &str,
    dek: Option<&[u8; 32]>,
) -> AppResult<()> {
    let row: Option<(String, String, String, bool, Option<String>)> = conn
        .prepare_cached(
            "SELECT space_id, title, subtitle, is_confidential, deleted_at FROM objects WHERE id = ?1",
        )?
        .query_row(params![object_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, i64>(3)? != 0, r.get(4)?))
        })
        .optional()?;

    let Some((space_id, title, subtitle, is_confidential, deleted_at)) = row else {
        delete_object_fts_conn(conn, object_id)?;
        return Ok(());
    };
    if deleted_at.is_some() || is_confidential {
        delete_object_fts_conn(conn, object_id)?;
        return Ok(());
    }

    let blocks = load_blocks_conn(conn, object_id, dek)?;
    let body = blocks
        .iter()
        .map(|b| {
            let mut s = if b.block_type == "table" {
                extract_table_plain_text(&b.props, &b.content)
            } else {
                strip_mention_markup(&b.content)
            };
            if let Some(d) = b.props.get("details").and_then(|v| v.as_str()) {
                s.push(' ');
                s.push_str(&strip_mention_markup(d));
            }
            if let Some(cap) = b.props.get("caption").and_then(|v| v.as_str()) {
                s.push(' ');
                s.push_str(cap);
            }
            s
        })
        .collect::<Vec<_>>()
        .join("\n");

    write_object_fts_conn(conn, object_id, &space_id, &title, &subtitle, &body, false)
}
