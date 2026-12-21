use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;

use super::helpers::{
    decrypt_field_if_encrypted, encrypt_field_if_conf, map_saved_query_row, new_id, now_iso,
    strip_mention_markup, truncate_snippet,
};
use super::search::rebuild_object_fts_conn;
use super::templates::sync_template_tag_mutation_conn;
use super::Database;

impl Database {
    // ---------- Tags, Collections, Queries ----------

    pub fn list_tags(&self, space_id: &str) -> AppResult<Vec<Tag>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT t.id, t.space_id, t.name, t.color, t.description, t.pinned, COALESCE(tc.cnt, 0) AS cnt, t.created_at
             FROM tags t
             LEFT JOIN (
                 SELECT otg.tag_id, COUNT(*) AS cnt
                 FROM object_tags otg
                 JOIN objects o ON o.id = otg.object_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL
                 GROUP BY otg.tag_id
             ) tc ON tc.tag_id = t.id
             WHERE t.space_id = ?1
             ORDER BY t.pinned DESC, cnt DESC, t.name ASC",
        )?;
        let rows = stmt.query_map(params![space_id], |r| {
            Ok(Tag {
                id: r.get(0)?,
                space_id: r.get(1)?,
                name: r.get(2)?,
                color: r.get(3)?,
                description: r.get(4)?,
                pinned: r.get::<_, i64>(5)? != 0,
                object_count: r.get(6)?,
                created_at: r.get(7)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn create_tag(&mut self, input: CreateTagInput) -> AppResult<Tag> {
        let cleaned = input.name.trim().trim_start_matches('#');
        let name = security::validate_non_empty(cleaned, 60, "tag name")?;
        let color = security::validate_color(&input.color)?;
        security::validate_text_len(&input.description, 300, "description")?;
        let pinned = input.pinned.unwrap_or(false);

        // JSON and Markdown batches already own a transaction. A savepoint keeps
        // the tag and its sync log entry atomic both inside and outside a batch.
        let tx = self.conn.savepoint()?;
        let dup: Option<String> = tx
            .prepare_cached(
                "SELECT id FROM tags WHERE space_id = ?1 AND LOWER(name) = LOWER(?2) LIMIT 1",
            )?
            .query_row(params![&input.space_id, &name], |r| r.get(0))
            .optional()?;
        if dup.is_some() {
            return Err(AppError::Conflict(format!("Tag '{name}' already exists")));
        }

        let det_id = crate::sync_primitives::deterministic_tag_id(&input.space_id, &name);
        let pk_taken: bool = tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM tags WHERE id = ?1)")?
            .query_row(params![&det_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
        let id = if pk_taken { new_id() } else { det_id };
        let created_at = now_iso();
        let hlc = self.hlc.tick();
        tx.execute(
            "INSERT INTO tags (id, space_id, name, color, description, pinned, hlc, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                input.space_id,
                name,
                color,
                input.description.trim(),
                if pinned { 1 } else { 0 },
                &hlc,
                created_at
            ],
        )
        .map_err(|e| {
            if e.to_string().contains("UNIQUE") {
                AppError::Conflict(format!("Tag '{name}' already exists"))
            } else {
                AppError::from(e)
            }
        })?;
        crate::sync_primitives::record_sync_change_conn(
            &tx,
            "tag",
            &id,
            Some(&input.space_id),
            crate::sync_primitives::ChangeOp::Upsert,
            &hlc,
        )?;
        tx.commit()?;
        Ok(Tag {
            id,
            space_id: input.space_id,
            name,
            color,
            description: input.description.trim().to_string(),
            pinned,
            object_count: 0,
            created_at,
        })
    }

    pub fn update_tag(
        &mut self,
        input: UpdateTagInput,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Tag> {
        let tx = self.conn.transaction()?;
        let existing = get_tag_conn(&tx, &input.id)?
            .ok_or_else(|| AppError::NotFound("tag".into()))?;

        let next_name = match input.name {
            Some(raw) => {
                let cleaned = raw.trim().trim_start_matches('#');
                let validated = security::validate_non_empty(cleaned, 60, "tag name")?;
                let dup: Option<String> = tx
                    .prepare_cached(
                        "SELECT id FROM tags WHERE space_id = ?1 AND LOWER(name) = LOWER(?2) AND id != ?3 LIMIT 1",
                    )?
                    .query_row(params![&existing.space_id, &validated, &existing.id], |r| r.get(0))
                    .optional()?;
                if dup.is_some() {
                    return Err(AppError::Conflict(format!("Tag '{validated}' already exists")));
                }
                validated
            }
            None => existing.name.clone(),
        };

        let next_color = match input.color {
            Some(raw) => security::validate_color(&raw)?,
            None => existing.color.clone(),
        };

        let next_desc = match input.description {
            Some(raw) => {
                security::validate_text_len(&raw, 300, "description")?;
                raw.trim().to_string()
            }
            None => existing.description.clone(),
        };

        let next_pinned = input.pinned.unwrap_or(existing.pinned);
        let hlc = self.hlc.tick();

        tx.execute(
            "UPDATE tags SET name = ?1, color = ?2, description = ?3, pinned = ?4, hlc = ?5 WHERE id = ?6",
            params![
                &next_name,
                &next_color,
                &next_desc,
                if next_pinned { 1 } else { 0 },
                &hlc,
                &existing.id
            ],
        )
        .map_err(|e| {
            if e.to_string().contains("UNIQUE") {
                AppError::Conflict(format!("Tag '{next_name}' already exists"))
            } else {
                AppError::from(e)
            }
        })?;
        crate::sync_primitives::record_sync_change_conn(
            &tx,
            "tag",
            &existing.id,
            Some(&existing.space_id),
            crate::sync_primitives::ChangeOp::Upsert,
            &hlc,
        )?;

        if next_name != existing.name {
            rewrite_inline_tag_mentions_conn(&tx, &existing.space_id, &existing.name, &next_name, dek)?;
            sync_template_tag_mutation_conn(
                &tx,
                &existing.space_id,
                None,
                None,
                Some(&existing.name),
                Some(&next_name),
                &hlc,
            )?;
        }

        let updated = get_tag_conn(&tx, &existing.id)?
            .ok_or_else(|| AppError::NotFound("tag".into()))?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn merge_tags(
        &mut self,
        input: MergeTagsInput,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Tag> {
        if input.source_tag_id == input.target_tag_id {
            return Err(AppError::Validation("Cannot merge a tag into itself".into()));
        }

        let tx = self.conn.transaction()?;
        let source = get_tag_conn(&tx, &input.source_tag_id)?
            .ok_or_else(|| AppError::NotFound("source tag".into()))?;
        let target = get_tag_conn(&tx, &input.target_tag_id)?
            .ok_or_else(|| AppError::NotFound("target tag".into()))?;

        if source.space_id != target.space_id {
            return Err(AppError::Validation(
                "Cannot merge tags from different spaces".into(),
            ));
        }

        // Reassign all tagged objects to the target tag safely without violating PRIMARY KEY
        tx.execute(
            "INSERT OR IGNORE INTO object_tags (object_id, tag_id)
             SELECT object_id, ?1 FROM object_tags WHERE tag_id = ?2",
            params![&target.id, &source.id],
        )?;

        // Preserve pinned state and fallback description from source if target description is empty
        let merged_pinned = target.pinned || source.pinned;
        let merged_desc = if target.description.trim().is_empty() && !source.description.trim().is_empty() {
            source.description.clone()
        } else {
            target.description.clone()
        };
        if merged_pinned != target.pinned || merged_desc != target.description {
            tx.execute(
                "UPDATE tags SET pinned = ?1, description = ?2 WHERE id = ?3",
                params![if merged_pinned { 1 } else { 0 }, &merged_desc, &target.id],
            )?;
        }

        // Rewrite any saved queries that reference the source tag ID
        rewrite_saved_query_tag_refs_conn(&tx, &source.space_id, &source.id, &target.id)?;

        // Rewrite inline #source_name mentions in blocks to #target_name
        if source.name != target.name {
            rewrite_inline_tag_mentions_conn(&tx, &source.space_id, &source.name, &target.name, dek)?;
        }

        // Keep `object_templates` tag arrays and inline #tags synchronized with merged tag
        let hlc = self.hlc.tick();
        sync_template_tag_mutation_conn(
            &tx,
            &source.space_id,
            Some(&source.id),
            Some(&target.id),
            if source.name != target.name {
                Some(source.name.as_str())
            } else {
                None
            },
            if source.name != target.name {
                Some(target.name.as_str())
            } else {
                None
            },
            &hlc,
        )?;

        // Remove source tag (cascades remaining object_tags rows)
        tx.execute("DELETE FROM tags WHERE id = ?1", params![&source.id])?;
        tx.execute("UPDATE tags SET hlc = ?1 WHERE id = ?2", params![&hlc, &target.id])?;
        crate::sync_primitives::record_sync_change_conn(
            &tx,
            "tag",
            &source.id,
            Some(&source.space_id),
            crate::sync_primitives::ChangeOp::Delete,
            &hlc,
        )?;
        crate::sync_primitives::record_sync_change_conn(
            &tx,
            "tag",
            &target.id,
            Some(&target.space_id),
            crate::sync_primitives::ChangeOp::Upsert,
            &hlc,
        )?;

        let merged = get_tag_conn(&tx, &target.id)?
            .ok_or_else(|| AppError::NotFound("target tag".into()))?;
        tx.commit()?;
        Ok(merged)
    }

    pub fn delete_tag(&mut self, tag_id: &str) -> AppResult<()> {
        let space_id: Option<String> = self
            .conn
            .prepare_cached("SELECT space_id FROM tags WHERE id = ?1")?
            .query_row(params![tag_id], |r| r.get(0))
            .optional()?;
        let hlc = self.hlc.tick();
        let sp = self.conn.savepoint()?;
        if let Some(ref sid) = space_id {
            sync_template_tag_mutation_conn(&sp, sid, Some(tag_id), None, None, None, &hlc)?;
        }
        sp.execute("DELETE FROM tags WHERE id = ?1", params![tag_id])?;
        crate::sync_primitives::record_sync_change_conn(
            &sp,
            "tag",
            tag_id,
            space_id.as_deref(),
            crate::sync_primitives::ChangeOp::Delete,
            &hlc,
        )?;
        sp.commit()?;
        Ok(())
    }

    pub fn list_collections(&self, space_id: &str) -> AppResult<Vec<Collection>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT c.id, c.space_id, c.type_id, c.name, c.description, c.icon, c.color,
                    COALESCE(cc.cnt, 0) AS cnt, c.created_at, c.updated_at
             FROM collections c
             LEFT JOIN (
                 SELECT co.collection_id, COUNT(*) AS cnt
                 FROM collection_objects co
                 JOIN objects o ON o.id = co.object_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL
                 GROUP BY co.collection_id
             ) cc ON cc.collection_id = c.id
             WHERE c.space_id = ?1
             ORDER BY c.name ASC",
        )?;
        let rows = stmt.query_map(params![space_id], |r| {
            Ok(Collection {
                id: r.get(0)?,
                space_id: r.get(1)?,
                type_id: r.get(2)?,
                name: r.get(3)?,
                description: r.get(4)?,
                icon: r.get(5)?,
                color: r.get(6)?,
                object_count: r.get(7)?,
                created_at: r.get(8)?,
                updated_at: r.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn create_collection(&self, input: CreateCollectionInput) -> AppResult<Collection> {
        let name = security::validate_non_empty(&input.name, 80, "collection name")?;
        let color = security::validate_color(&input.color)?;
        let icon = security::validate_non_empty(&input.icon, 40, "icon")?;
        security::validate_text_len(&input.description, 400, "description")?;
        let id = new_id();
        let now = now_iso();
        let hlc = self.hlc.tick();
        self.conn.execute(
            "INSERT INTO collections (id, space_id, type_id, name, description, icon, color, hlc, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![id, input.space_id, input.type_id, name, input.description.trim(), icon, color, &hlc, now, now],
        )?;
        crate::sync_primitives::record_sync_change_conn(
            &self.conn,
            "collection",
            &id,
            Some(&input.space_id),
            crate::sync_primitives::ChangeOp::Upsert,
            &hlc,
        )?;
        Ok(Collection {
            id,
            space_id: input.space_id,
            type_id: input.type_id,
            name,
            description: input.description.trim().to_string(),
            icon,
            color,
            object_count: 0,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn delete_collection(&mut self, collection_id: &str) -> AppResult<()> {
        let space_id: Option<String> = self
            .conn
            .prepare_cached("SELECT space_id FROM collections WHERE id = ?1")?
            .query_row(params![collection_id], |r| r.get(0))
            .optional()?;
        let hlc = self.hlc.tick();
        let sp = self.conn.savepoint()?;
        sp.execute(
            "DELETE FROM collections WHERE id = ?1",
            params![collection_id],
        )?;
        crate::sync_primitives::record_sync_change_conn(
            &sp,
            "collection",
            collection_id,
            space_id.as_deref(),
            crate::sync_primitives::ChangeOp::Delete,
            &hlc,
        )?;
        sp.commit()?;
        Ok(())
    }

    pub fn list_saved_queries(&self, space_id: &str) -> AppResult<Vec<SavedQuery>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, space_id, name, description, icon, view_mode, filter_json, created_at, updated_at
             FROM saved_queries WHERE space_id = ?1 ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![space_id], map_saved_query_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_saved_query(&self, input: UpsertQueryInput) -> AppResult<SavedQuery> {
        let name = security::validate_non_empty(&input.name, 80, "query name")?;
        let view_mode = security::validate_view_mode(&input.view_mode)?;
        let icon = security::validate_non_empty(&input.icon, 40, "icon")?;
        security::validate_text_len(&input.description, 400, "description")?;
        let filter_str = serde_json::to_string(&input.filter_json)?;
        let now = now_iso();
        let hlc = self.hlc.tick();

        let id = if let Some(qid) = input.id {
            let changed = self.conn.execute(
                "UPDATE saved_queries SET name = ?1, description = ?2, icon = ?3, view_mode = ?4, filter_json = ?5, hlc = ?6, updated_at = ?7
                 WHERE id = ?8 AND space_id = ?9",
                params![name, input.description.trim(), icon, view_mode, filter_str, &hlc, now, qid, input.space_id],
            )?;
            if changed == 0 {
                return Err(AppError::NotFound("saved query".into()));
            }
            qid
        } else {
            let qid = new_id();
            self.conn.execute(
                "INSERT INTO saved_queries (id, space_id, name, description, icon, view_mode, filter_json, hlc, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![qid, input.space_id, name, input.description.trim(), icon, view_mode, filter_str, &hlc, now, now],
            )?;
            qid
        };
        crate::sync_primitives::record_sync_change_conn(
            &self.conn,
            "saved_query",
            &id,
            Some(&input.space_id),
            crate::sync_primitives::ChangeOp::Upsert,
            &hlc,
        )?;

        let mut stmt = self.conn.prepare_cached(
            "SELECT id, space_id, name, description, icon, view_mode, filter_json, created_at, updated_at
             FROM saved_queries WHERE id = ?1 AND space_id = ?2",
        )?;
        Ok(stmt.query_row(params![id, input.space_id], map_saved_query_row)?)
    }

    pub fn delete_saved_query(&mut self, query_id: &str) -> AppResult<()> {
        let space_id: Option<String> = self
            .conn
            .prepare_cached("SELECT space_id FROM saved_queries WHERE id = ?1")?
            .query_row(params![query_id], |r| r.get(0))
            .optional()?;
        let hlc = self.hlc.tick();
        let sp = self.conn.savepoint()?;
        sp.execute(
            "DELETE FROM saved_queries WHERE id = ?1",
            params![query_id],
        )?;
        crate::sync_primitives::record_sync_change_conn(
            &sp,
            "saved_query",
            query_id,
            space_id.as_deref(),
            crate::sync_primitives::ChangeOp::Delete,
            &hlc,
        )?;
        sp.commit()?;
        Ok(())
    }
}

fn get_tag_conn(conn: &Connection, tag_id: &str) -> AppResult<Option<Tag>> {
    let mut stmt = conn.prepare_cached(
        "SELECT t.id, t.space_id, t.name, t.color, t.description, t.pinned,
                (SELECT COUNT(*)
                 FROM object_tags otg
                 JOIN objects o ON o.id = otg.object_id
                 WHERE otg.tag_id = t.id AND o.space_id = t.space_id AND o.deleted_at IS NULL) AS cnt,
                t.created_at
         FROM tags t
         WHERE t.id = ?1",
    )?;
    let tag = stmt
        .query_row(params![tag_id], |r| {
            Ok(Tag {
                id: r.get(0)?,
                space_id: r.get(1)?,
                name: r.get(2)?,
                color: r.get(3)?,
                description: r.get(4)?,
                pinned: r.get::<_, i64>(5)? != 0,
                object_count: r.get(6)?,
                created_at: r.get(7)?,
            })
        })
        .optional()?;
    Ok(tag)
}

fn rewrite_saved_query_tag_refs_conn(
    conn: &Connection,
    space_id: &str,
    source_tag_id: &str,
    target_tag_id: &str,
) -> AppResult<()> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, filter_json FROM saved_queries WHERE space_id = ?1",
    )?;
    let rows: Vec<(String, String)> = stmt
        .query_map(params![space_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let now = now_iso();
    for (qid, raw_json) in rows {
        let Ok(mut val) = serde_json::from_str::<Value>(&raw_json) else {
            continue;
        };
        let mut changed = false;
        if let Some(obj) = val.as_object_mut() {
            if obj.get("tagId").and_then(|v| v.as_str()) == Some(source_tag_id) {
                obj.insert("tagId".into(), Value::String(target_tag_id.to_string()));
                changed = true;
            }
            if let Some(arr) = obj.get_mut("filters").and_then(|v| v.as_array_mut()) {
                for rule in arr.iter_mut() {
                    if let Some(robj) = rule.as_object_mut()
                        && robj.get("field").and_then(|v| v.as_str()) == Some("tag")
                        && robj.get("value").and_then(|v| v.as_str()) == Some(source_tag_id)
                    {
                        robj.insert("value".into(), Value::String(target_tag_id.to_string()));
                        changed = true;
                    }
                }
            }
        }
        if changed {
            let next_str = serde_json::to_string(&val)?;
            conn.prepare_cached(
                "UPDATE saved_queries SET filter_json = ?1, updated_at = ?2 WHERE id = ?3",
            )?
            .execute(params![next_str, &now, &qid])?;
        }
    }
    Ok(())
}

fn is_inline_tag_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || ch == '_'
        || ch == '-'
        || ('\u{3040}'..='\u{30ff}').contains(&ch)
        || ('\u{3400}'..='\u{9fff}').contains(&ch)
}

pub fn is_inline_tag_boundary_before(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '。' | '、'
                | '！'
                | '？'
                | '（'
                | '）'
                | '('
                | ')'
                | '['
                | ']'
                | '「'
                | '」'
                | '『'
                | '』'
                | '【'
                | '】'
                | '〈'
                | '〉'
                | '《'
                | '》'
        )
}

/// Replaces inline `#old_name` tokens matching `RICH_INLINE_TOKEN_RE` boundaries with `#new_name`.
pub fn replace_inline_tag_tokens(text: &str, old_name: &str, new_name: &str) -> Option<String> {
    if old_name.is_empty()
        || new_name.is_empty()
        || !old_name.chars().all(is_inline_tag_char)
        || !text.contains('#')
    {
        return None;
    }
    let old_lower = old_name.to_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut last_copy = 0usize;
    let mut changed = false;

    for (byte_idx, ch) in text.char_indices() {
        if ch != '#' {
            continue;
        }
        // Match at start of string, after whitespace, or after natural Japanese sentence/bracket boundaries
        let prev_ok = byte_idx == 0
            || text[..byte_idx]
                .chars()
                .next_back()
                .is_some_and(is_inline_tag_boundary_before);
        if !prev_ok {
            continue;
        }
        let after_hash = &text[byte_idx + 1..];
        let mut token_len = 0usize;
        for (rel_idx, t_ch) in after_hash.char_indices() {
            if is_inline_tag_char(t_ch) {
                token_len = rel_idx + t_ch.len_utf8();
            } else {
                break;
            }
        }
        if token_len == 0 {
            continue;
        }
        let token = &after_hash[..token_len];
        if token.to_lowercase() == old_lower {
            out.push_str(&text[last_copy..byte_idx]);
            out.push('#');
            out.push_str(new_name);
            last_copy = byte_idx + 1 + token_len;
            changed = true;
        }
    }

    if !changed {
        return None;
    }
    out.push_str(&text[last_copy..]);
    Some(out)
}

fn rewrite_inline_tag_mentions_conn(
    conn: &Connection,
    space_id: &str,
    old_name: &str,
    new_name: &str,
    dek: Option<&[u8; 32]>,
) -> AppResult<()> {
    if old_name.is_empty() || new_name.is_empty() || !old_name.chars().all(is_inline_tag_char) {
        return Ok(());
    }

    // SQL prefilter skips plaintext blocks without `#` while still inspecting confidential encrypted blocks
    let mut stmt = conn.prepare_cached(
        "SELECT b.id, b.object_id, b.content, o.is_confidential, o.deleted_at
         FROM blocks b
         JOIN objects o ON o.id = b.object_id
         WHERE o.space_id = ?1 AND b.block_type != 'code'
           AND (o.is_confidential = 1 OR instr(b.content, '#') > 0)",
    )?;
    let rows: Vec<(String, String, String, bool, Option<String>)> = stmt
        .query_map(params![space_id], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, i64>(3)? != 0,
                r.get(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let now = now_iso();
    let mut dirty_all_objects: HashSet<String> = HashSet::new();
    let mut dirty_non_conf_objects: HashSet<String> = HashSet::new();

    for (block_id, object_id, raw_content, is_conf, deleted_at) in rows {
        let plain = if is_conf && security::is_encrypted_token(&raw_content) {
            match decrypt_field_if_encrypted(dek, &object_id, "block_content", &raw_content) {
                Ok(p) => p,
                Err(_) => continue,
            }
        } else {
            raw_content
        };

        let Some(updated_plain) = replace_inline_tag_tokens(&plain, old_name, new_name) else {
            continue;
        };

        let stored = encrypt_field_if_conf(is_conf, dek, &object_id, "block_content", &updated_plain)?;
        conn.prepare_cached("UPDATE blocks SET content = ?1, updated_at = ?2 WHERE id = ?3")?
            .execute(params![stored, &now, &block_id])?;

        dirty_all_objects.insert(object_id.clone());
        if !is_conf && deleted_at.is_none() {
            dirty_non_conf_objects.insert(object_id);
        }
    }

    // Bump revision & updated_at on every modified object so optimistic concurrency stays consistent
    for object_id in &dirty_all_objects {
        conn.prepare_cached(
            "UPDATE objects SET revision = revision + 1, updated_at = ?1 WHERE id = ?2",
        )?
        .execute(params![&now, object_id])?;
    }

    // Refresh excerpt and full FTS indexes (including toggle details & image captions via rebuild_object_fts_conn)
    for object_id in dirty_non_conf_objects {
        let mut bstmt = conn.prepare_cached(
            "SELECT content FROM blocks WHERE object_id = ?1 ORDER BY position ASC",
        )?;
        let contents: Vec<String> = bstmt
            .query_map(params![&object_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let body_plain: String = contents
            .iter()
            .map(|c| strip_mention_markup(c))
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let excerpt = truncate_snippet(&body_plain, 220);
        conn.prepare_cached("UPDATE objects SET excerpt = ?1 WHERE id = ?2")?
            .execute(params![&excerpt, &object_id])?;
        rebuild_object_fts_conn(conn, &object_id, dek)?;
    }

    Ok(())
}

