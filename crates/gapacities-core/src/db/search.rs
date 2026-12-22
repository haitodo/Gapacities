use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Row, params};
use unicode_normalization::UnicodeNormalization;

use crate::error::AppResult;
use crate::models::SearchHit;

use super::Database;
use super::helpers::{
    BlockText, ObjectText, decrypt_field_if_encrypted, decrypt_field_or_placeholder,
    load_blocks_conn, truncate_snippet,
};

pub(super) fn search_tokens(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|term| term.replace('"', ""))
        .filter(|term| !term.is_empty())
        .collect()
}

pub(super) fn unigram_query(tokens: &[String]) -> Option<String> {
    let phrases = tokens
        .iter()
        .map(|term| to_unigram_hex(term))
        .filter(|hex| !hex.is_empty())
        .map(|hex| format!("\"{hex}\""))
        .collect::<Vec<_>>();
    (!phrases.is_empty()).then(|| phrases.join(" AND "))
}

fn map_hit(row: &Row<'_>) -> rusqlite::Result<SearchHit> {
    Ok(SearchHit {
        object_id: row.get(0)?,
        title: row.get(1)?,
        subtitle: row.get(2)?,
        type_id: row.get(3)?,
        type_name: row.get(4)?,
        type_icon: row.get(5)?,
        type_color: row.get(6)?,
        daily_date: row.get(7)?,
        snippet: row.get(8)?,
        score: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn decrypt_hit(hit: &mut SearchHit, dek: Option<&[u8; 32]>) {
    hit.title = decrypt_field_or_placeholder(
        dek,
        &hit.object_id,
        "title",
        &hit.title,
        "[Encrypted Object]",
    );
    hit.subtitle = decrypt_field_or_placeholder(dek, &hit.object_id, "subtitle", &hit.subtitle, "");
}

/// Search only while unlocked. Never persist decrypted tokens or index private text.
/// Stop reading blocks as soon as every term has matched, even across different fields.
pub(super) fn confidential_match(
    conn: &Connection,
    object_id: &str,
    title: &str,
    subtitle: &str,
    tokens: &[String],
    key: &[u8; 32],
) -> AppResult<Option<(f64, String)>> {
    const MASK: &str = "[Encrypted — AES-256-GCM]";
    let title = normalize_search_text(title);
    let mut remaining: Vec<&str> = tokens
        .iter()
        .map(String::as_str)
        .filter(|token| !title.contains(token))
        .collect();
    if remaining.is_empty() {
        return Ok(Some((-5.0, MASK.into())));
    }
    let subtitle = normalize_search_text(subtitle);
    remaining.retain(|token| !subtitle.contains(token));
    if remaining.is_empty() {
        return Ok(Some((-1.0, MASK.into())));
    }

    let mut stmt = conn.prepare_cached(
        "SELECT block_type, content, props_json FROM blocks
         WHERE object_id = ?1 ORDER BY sort_key, position",
    )?;
    let mut rows = stmt.query([object_id])?;
    let mut snippet = String::new();
    while let Some(row) = rows.next()? {
        let block_type: String = row.get(0)?;
        let content = decrypt_field_if_encrypted(
            Some(key),
            object_id,
            "block_content",
            &row.get::<_, String>(1)?,
        )?;
        let raw_props = decrypt_field_if_encrypted(
            Some(key),
            object_id,
            "block_props",
            &row.get::<_, String>(2)?,
        )?;
        let props = serde_json::from_str(&raw_props).unwrap_or_default();
        let block = BlockText::new(&block_type, &content, &props);
        for field in block.search_fields() {
            let field_norm = normalize_search_text(field);
            let before = remaining.len();
            remaining.retain(|token| !field_norm.contains(token));
            if before != remaining.len() && snippet.is_empty() {
                snippet = truncate_snippet(field, 140);
            }
            if remaining.is_empty() {
                return Ok(Some((-1.0, snippet)));
            }
        }
    }
    Ok(None)
}

impl Database {
    pub fn search_objects(
        &self,
        space_id: &str,
        query: &str,
        limit: i64,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<SearchHit>> {
        let trimmed = query.trim();
        let limit = limit.clamp(1, 100);
        if trimmed.is_empty() {
            let mut stmt = self.conn.prepare_cached(
                "SELECT o.id, o.title, o.subtitle, o.type_id, ot.name, ot.icon, ot.color,
                        o.daily_date, o.excerpt, 0.0, o.updated_at, o.is_confidential
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL
                   AND NOT (o.is_confidential = 1 AND ot.slug = 'file')
                 ORDER BY o.updated_at DESC, o.id
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![space_id, limit], |row| {
                let mut hit = map_hit(row)?;
                if row.get::<_, bool>(11)? {
                    decrypt_hit(&mut hit, dek);
                }
                Ok(hit)
            })?;
            return Ok(rows.collect::<rusqlite::Result<_>>()?);
        }

        let tokens = search_tokens(trimmed);
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let mut hits = Vec::new();
        let mut seen = HashSet::new();
        // Preserve ranking priority. Only the first two indexes contain readable snippets.
        for table in [
            "objects_fts_trigram",
            "objects_fts_unicode",
            "objects_fts_unigram",
        ] {
            let fts_query = match table {
                "objects_fts_trigram" => {
                    if tokens.iter().any(|term| term.chars().take(3).count() < 3) {
                        continue;
                    }
                    tokens
                        .iter()
                        .map(|term| format!("\"{term}\""))
                        .collect::<Vec<_>>()
                        .join(" AND ")
                }
                "objects_fts_unicode" => tokens
                    .iter()
                    .map(|term| format!("\"{term}\"*"))
                    .collect::<Vec<_>>()
                    .join(" AND "),
                _ => {
                    if trimmed.chars().count() > 160 {
                        continue;
                    }
                    let Some(query) = unigram_query(&tokens) else {
                        continue;
                    };
                    query
                }
            };
            let snippet = if table == "objects_fts_unigram" {
                "o.excerpt".to_owned()
            } else {
                format!("snippet({table}, 4, '[', ']', '...', 18)")
            };
            let mut stmt = self.conn.prepare_cached(&format!(
                "SELECT o.id, o.title, o.subtitle, o.type_id, ot.name, ot.icon, ot.color,
                        o.daily_date, {snippet},
                        bm25({table}, 0.0, 0.0, 10.0, 5.0, 1.0) AS rank,
                        o.updated_at, o.excerpt, o.rowid
                 FROM {table}
                 JOIN objects o ON o.rowid = {table}.rowid
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE {table}.space_id = ?1 AND o.space_id = ?1
                   AND o.deleted_at IS NULL AND o.is_confidential = 0
                   AND {table} MATCH ?2
                 ORDER BY rank ASC, o.id
                 LIMIT ?3"
            ))?;
            let mut rows = stmt.query(params![space_id, fts_query, limit])?;
            while let Some(row) = rows.next()? {
                if !seen.insert(row.get::<_, i64>(12)?) {
                    continue;
                }
                let mut hit = map_hit(row)?;
                if hit.snippet.trim().is_empty() {
                    hit.snippet = row.get(11)?;
                }
                hits.push(hit);
                if hits.len() == limit as usize {
                    return Ok(hits);
                }
            }
        }

        if let Some(key) = dek {
            let normalized: Vec<_> = tokens
                .iter()
                .map(|term| normalize_search_text(term))
                .collect();
            let mut stmt = self.conn.prepare_cached(
                "SELECT o.id, o.title, o.subtitle, o.type_id, ot.name, ot.icon, ot.color,
                        o.daily_date, '', 0.0, o.updated_at
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND o.is_confidential = 1
                   AND ot.slug != 'file'
                 ORDER BY o.updated_at DESC, o.id",
            )?;
            let mut rows = stmt.query([space_id])?;
            while let Some(row) = rows.next()? {
                let mut hit = map_hit(row)?;
                decrypt_hit(&mut hit, Some(key));
                if let Some((score, snippet)) = confidential_match(
                    &self.conn,
                    &hit.object_id,
                    &hit.title,
                    &hit.subtitle,
                    &normalized,
                    key,
                )? {
                    hit.score = score;
                    hit.snippet = snippet;
                    hits.push(hit);
                    if hits.len() == limit as usize {
                        break;
                    }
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

pub(crate) fn delete_object_fts_conn(conn: &Connection, object_id: &str) -> AppResult<()> {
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
    .execute(params![
        rowid, object_id, space_id, uni_title, uni_sub, uni_body
    ])?;
    Ok(())
}

pub(super) fn load_object_text_conn(
    conn: &Connection,
    object_id: &str,
    dek: Option<&[u8; 32]>,
) -> AppResult<ObjectText> {
    let mut text = ObjectText::default();
    for block in load_blocks_conn(conn, object_id, dek)? {
        text.push(&BlockText::new(
            &block.block_type,
            &block.content,
            &block.props,
        ));
    }
    Ok(text)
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

    let text = load_object_text_conn(conn, object_id, dek)?;
    let excerpt = text.excerpt(false);
    conn.prepare_cached(
        "UPDATE objects SET excerpt = ?1, word_count = ?2
         WHERE id = ?3 AND (excerpt != ?1 OR word_count != ?2)",
    )?
    .execute(params![excerpt, text.word_count, object_id])?;
    write_object_fts_conn(
        conn,
        object_id,
        &space_id,
        &title,
        &subtitle,
        &text.fts_body,
        false,
    )
}
