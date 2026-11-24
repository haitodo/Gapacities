use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::json;

use crate::blob_store;
use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;

use super::helpers::{
    count_words_bilingual, decrypt_field_if_encrypted, decrypt_field_or_placeholder,
    encrypt_field_if_conf, finalize_object_summary, load_blocks_conn, local_today_ymd,
    map_raw_object_summary, new_id, now_iso, prepare_blocks_payload, strip_inline_markdown,
    sync_object_links_conn, truncate_snippet,
};
use super::media::gc_orphaned_media_assets_conn;
use super::search::{
    delete_object_fts_conn, normalize_search_text, rebuild_object_fts_conn, to_unigram_hex,
    write_object_fts_conn,
};
use super::Database;

impl Database {
    // ---------- Objects ----------

    pub fn create_object(
        &mut self,
        input: CreateObjectInput,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        self.create_object_with_confidential(input, false, dek)
    }

    /// Lightweight object creation returning only the generated ID (skips `get_object_detail` readback).
    /// Uses a savepoint so callers (e.g., bulk imports) can batch many calls inside an outer transaction.
    pub fn create_object_id_with_confidential(
        &mut self,
        input: CreateObjectInput,
        is_confidential: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<String> {
        let title = if input.title.trim().is_empty() {
            "Untitled".to_string()
        } else {
            security::validate_text_len(&input.title, 240, "title")?;
            input.title.trim().to_string()
        };
        let subtitle = input.subtitle.unwrap_or_default();
        security::validate_text_len(&subtitle, 500, "subtitle")?;

        let (default_layout, type_color): (String, String) = self
            .conn
            .prepare_cached(
                "SELECT default_layout, color FROM object_types WHERE id = ?1 AND space_id = ?2",
            )?
            .query_row(params![input.type_id, input.space_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;

        let layout = match input.layout.as_deref() {
            Some(l) => security::validate_layout(l)?.to_string(),
            None => default_layout,
        };
        if let Some(ref d) = input.daily_date {
            security::validate_date_yyyy_mm_dd(d)?;
        }
        let cover_color = match input.cover_color {
            Some(c) if !c.trim().is_empty() => Some(security::validate_color(&c)?),
            _ => Some(type_color),
        };
        let props_str = serde_json::to_string(&input.properties.unwrap_or_else(|| json!({})))?;
        if is_confidential && dek.is_none() {
            return Err(AppError::VaultLocked);
        }

        let id = new_id();
        let now = now_iso();
        let created_day = local_today_ymd();

        let initial_blocks = input.initial_blocks.unwrap_or_else(|| {
            vec![BlockInput {
                id: None,
                block_type: "paragraph".into(),
                content: String::new(),
                props: json!({}),
            }]
        });
        let prepared = prepare_blocks_payload(&id, is_confidential, dek, initial_blocks)?;

        let stored_title = encrypt_field_if_conf(is_confidential, dek, &id, "title", &title)?;
        let stored_subtitle =
            encrypt_field_if_conf(is_confidential, dek, &id, "subtitle", &subtitle)?;
        let stored_props =
            encrypt_field_if_conf(is_confidential, dek, &id, "properties", &props_str)?;

        let mut stored_blocks = Vec::with_capacity(prepared.blocks.len());
        for b in prepared.blocks {
            let stored_content =
                encrypt_field_if_conf(is_confidential, dek, &id, "block_content", &b.plain_content)?;
            let stored_b_props =
                encrypt_field_if_conf(is_confidential, dek, &id, "block_props", &b.plain_props)?;
            stored_blocks.push((
                b.id,
                b.position,
                b.block_type,
                stored_content,
                stored_b_props,
            ));
        }

        // Single atomic savepoint/transaction for object + tags + collections + blocks + links + FTS5
        let sp = self.conn.savepoint()?;
        sp.prepare_cached(
            "INSERT INTO objects
             (id, space_id, type_id, title, subtitle, icon, cover_color, cover_media_id, layout, wide_mode, daily_date, properties_json, excerpt, pinned, is_confidential, word_count, revision, created_day, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12, 0, ?13, ?14, 1, ?15, ?16, ?17)",
        )?
        .execute(params![
            id,
            input.space_id,
            input.type_id,
            stored_title,
            stored_subtitle,
            input.icon,
            cover_color,
            input.cover_media_id,
            layout,
            input.daily_date,
            stored_props,
            prepared.excerpt,
            if is_confidential { 1 } else { 0 },
            prepared.word_count,
            created_day,
            now,
            now
        ])?;

        if let Some(tag_ids) = input.tag_ids {
            let mut stmt = sp.prepare_cached(
                "INSERT OR IGNORE INTO object_tags (object_id, tag_id) VALUES (?1, ?2)",
            )?;
            for tid in tag_ids {
                stmt.execute(params![id, tid])?;
            }
        }
        if let Some(col_ids) = input.collection_ids {
            let mut stmt = sp.prepare_cached(
                "INSERT OR IGNORE INTO collection_objects (collection_id, object_id, position) VALUES (?1, ?2, 0)",
            )?;
            for cid in col_ids {
                stmt.execute(params![cid, id])?;
            }
        }
        {
            let mut stmt = sp.prepare_cached(
                "INSERT INTO blocks (id, object_id, position, block_type, content, props_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (bid, pos, btype, content, props_str) in &stored_blocks {
                stmt.execute(params![bid, id, pos, btype, content, props_str, now, now])?;
            }
        }

        sync_object_links_conn(&sp, &input.space_id, &id, prepared.extracted_links, &now)?;
        write_object_fts_conn(
            &sp,
            &id,
            &input.space_id,
            &title,
            &subtitle,
            &prepared.fts_body,
            is_confidential,
        )?;
        sp.commit()?;

        Ok(id)
    }

    pub fn create_object_with_confidential(
        &mut self,
        input: CreateObjectInput,
        is_confidential: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let id = self.create_object_id_with_confidential(input, is_confidential, dek)?;
        self.get_object_detail(&id, dek)
    }

    pub fn update_object_meta(
        &mut self,
        input: UpdateObjectMetaInput,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let now = now_iso();
        let existing = self.get_object_summary(&input.id, dek)?;

        if let Some(expected_rev) = input.expected_revision
            && existing.revision != expected_rev
        {
            return Err(AppError::Conflict(
                "このオブジェクトは別のビューまたはパネルで更新されました。最新の内容を再読み込みしてください。".into(),
            ));
        }
        if existing.is_confidential && dek.is_none() {
            return Err(AppError::VaultLocked);
        }

        let type_id = match input.type_id {
            Some(ref tid) if tid != &existing.type_id => {
                let exists: i64 = self
                    .conn
                    .prepare_cached(
                        "SELECT COUNT(*) FROM object_types WHERE id = ?1 AND space_id = ?2",
                    )?
                    .query_row(params![tid, existing.space_id], |r| r.get(0))?;
                if exists == 0 {
                    return Err(AppError::NotFound("target object type".into()));
                }
                tid.clone()
            }
            _ => existing.type_id.clone(),
        };

        let title = match input.title {
            Some(t) => {
                security::validate_text_len(&t, 240, "title")?;
                if t.trim().is_empty() {
                    "Untitled".to_string()
                } else {
                    t.trim().to_string()
                }
            }
            None => existing.title.clone(),
        };
        let subtitle = match input.subtitle {
            Some(s) => {
                security::validate_text_len(&s, 500, "subtitle")?;
                s
            }
            None => existing.subtitle.clone(),
        };
        let icon = match input.icon {
            Some(v) => v,
            None => existing.icon.clone(),
        };
        let cover_color = match input.cover_color {
            Some(Some(c)) if !c.trim().is_empty() => Some(security::validate_color(&c)?),
            Some(_) => None,
            None => existing.cover_color.clone(),
        };
        let cover_media_id = match input.cover_media_id {
            Some(v) => v,
            None => existing.cover_media_id.clone(),
        };
        let layout = match input.layout {
            Some(l) => security::validate_layout(&l)?.to_string(),
            None => existing.layout.clone(),
        };
        let wide_mode = input.wide_mode.unwrap_or(existing.wide_mode);
        let pinned = input.pinned.unwrap_or(existing.pinned);
        let properties_plain = match input.properties {
            Some(v) => serde_json::to_string(&v)?,
            None => serde_json::to_string(&existing.properties)?,
        };

        let fts_needs_rebuild =
            !existing.is_confidential && (title != existing.title || subtitle != existing.subtitle);

        // Encrypt metadata fields when confidential so raw SQLite leaks zero plaintext!
        let stored_title = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            &input.id,
            "title",
            &title,
        )?;
        let stored_subtitle = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            &input.id,
            "subtitle",
            &subtitle,
        )?;
        let stored_props = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            &input.id,
            "properties",
            &properties_plain,
        )?;

        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "UPDATE objects
             SET type_id = ?1, title = ?2, subtitle = ?3, icon = ?4, cover_color = ?5, cover_media_id = ?6,
                 layout = ?7, wide_mode = ?8, properties_json = ?9, pinned = ?10,
                 revision = revision + 1, updated_at = ?11
             WHERE id = ?12",
        )?
        .execute(params![
            type_id,
            stored_title,
            stored_subtitle,
            icon,
            cover_color,
            cover_media_id,
            layout,
            if wide_mode { 1 } else { 0 },
            stored_props,
            if pinned { 1 } else { 0 },
            now,
            input.id
        ])?;

        if let Some(tag_ids) = input.tag_ids {
            tx.prepare_cached("DELETE FROM object_tags WHERE object_id = ?1")?
                .execute(params![input.id])?;
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO object_tags (object_id, tag_id) VALUES (?1, ?2)",
            )?;
            for tid in tag_ids {
                stmt.execute(params![input.id, tid])?;
            }
        }
        if let Some(col_ids) = input.collection_ids {
            tx.prepare_cached("DELETE FROM collection_objects WHERE object_id = ?1")?
                .execute(params![input.id])?;
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO collection_objects (collection_id, object_id, position) VALUES (?1, ?2, 0)",
            )?;
            for cid in col_ids {
                stmt.execute(params![cid, input.id])?;
            }
        }
        if fts_needs_rebuild {
            rebuild_object_fts_conn(&tx, &input.id, dek)?;
        }
        // Garbage-collect replaced/removed cover media if no longer referenced anywhere in the space
        let orphaned_shas = if existing.cover_media_id != cover_media_id
            && let Some(old_media_id) = existing.cover_media_id.as_deref()
        {
            gc_orphaned_media_assets_conn(&tx, &existing.space_id, &[old_media_id.to_string()], dek)?
        } else {
            Vec::new()
        };
        tx.commit()?;
        for sha in orphaned_shas {
            let _ = blob_store::delete_blob(&self.vault_dir, &sha);
        }

        self.get_object_detail(&input.id, dek)
    }

    pub fn duplicate_object(
        &mut self,
        object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let orig = self.get_object_detail(object_id, dek)?;
        let o = orig.object;
        let new_title = format!("{} (Copy)", o.title);
        let cloned_blocks: Vec<BlockInput> = orig
            .blocks
            .into_iter()
            .map(|b| BlockInput {
                id: None,
                block_type: b.block_type,
                content: b.content,
                props: b.props,
            })
            .collect();
        self.create_object_with_confidential(
            CreateObjectInput {
                space_id: o.space_id,
                type_id: o.type_id,
                title: new_title,
                subtitle: if o.subtitle.is_empty() { None } else { Some(o.subtitle) },
                icon: o.icon,
                cover_color: o.cover_color,
                cover_media_id: o.cover_media_id,
                layout: Some(o.layout),
                daily_date: None,
                properties: Some(o.properties),
                tag_ids: Some(o.tag_ids),
                collection_ids: Some(o.collection_ids),
                initial_blocks: Some(cloned_blocks),
            },
            o.is_confidential,
            dek,
        )
    }

    pub fn set_object_confidential(
        &mut self,
        object_id: &str,
        confidential: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let key = dek.ok_or_else(|| {
            AppError::Validation(
                "機密暗号化を有効にするには、先にSecurity Centerでマスターパスフレーズを設定してください。".into(),
            )
        })?;
        let current_summary = self.get_object_summary(object_id, Some(key))?;
        let current_blocks = self.load_blocks(object_id, Some(key))?;
        let now = now_iso();

        let stored_title = encrypt_field_if_conf(
            confidential,
            Some(key),
            object_id,
            "title",
            &current_summary.title,
        )?;
        let stored_subtitle = encrypt_field_if_conf(
            confidential,
            Some(key),
            object_id,
            "subtitle",
            &current_summary.subtitle,
        )?;
        let props_plain = serde_json::to_string(&current_summary.properties)?;
        let stored_props = encrypt_field_if_conf(
            confidential,
            Some(key),
            object_id,
            "properties",
            &props_plain,
        )?;

        // Compute plaintext excerpt, word count, and FTS body in memory (single atomic transaction!)
        let mut plain_texts: Vec<String> = Vec::with_capacity(current_blocks.len());
        let mut fts_parts: Vec<String> = Vec::with_capacity(current_blocks.len());
        for b in &current_blocks {
            let stripped = strip_inline_markdown(&b.content);
            if !b.content.trim().is_empty() {
                plain_texts.push(stripped.clone());
            }
            let mut fts_line = stripped;
            if let Some(d) = b.props.get("details").and_then(|v| v.as_str()) {
                let sd = strip_inline_markdown(d);
                if !d.trim().is_empty() {
                    plain_texts.push(sd.clone());
                }
                fts_line.push(' ');
                fts_line.push_str(&sd);
            }
            if let Some(cap) = b.props.get("caption").and_then(|v| v.as_str()) {
                fts_line.push(' ');
                fts_line.push_str(cap);
            }
            fts_parts.push(fts_line);
        }
        let joined_plain = plain_texts.join(" ");
        let word_count = count_words_bilingual(&joined_plain);
        let excerpt = if confidential {
            "[Encrypted — AES-256-GCM]".to_string()
        } else {
            truncate_snippet(&joined_plain, 220)
        };
        let fts_body = fts_parts.join("\n");

        let mut updated_blocks = Vec::with_capacity(current_blocks.len());
        for b in &current_blocks {
            let stored_content = encrypt_field_if_conf(
                confidential,
                Some(key),
                object_id,
                "block_content",
                &b.content,
            )?;
            let b_props_plain = serde_json::to_string(&b.props)?;
            let stored_b_props = encrypt_field_if_conf(
                confidential,
                Some(key),
                object_id,
                "block_props",
                &b_props_plain,
            )?;
            updated_blocks.push((b.id.clone(), stored_content, stored_b_props));
        }

        // Load existing outgoing links & revision rows to encrypt/decrypt them cleanly as well
        let existing_links: Vec<(String, String)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, context_snippet FROM object_links WHERE source_object_id = ?1",
            )?;
            let rows = stmt.query_map(params![object_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (lid, raw_snip) = r?;
                let plain_snip =
                    decrypt_field_if_encrypted(Some(key), object_id, "link_snippet", &raw_snip)?;
                out.push((lid, plain_snip));
            }
            out
        };

        let existing_revs: Vec<(String, String, String, String, String)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, title, subtitle, properties_json, blocks_json FROM object_revisions WHERE object_id = ?1",
            )?;
            let rows = stmt.query_map(params![object_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;
            let mut out = Vec::new();
            for r in rows {
                let (rid, rt, rs, rp, rb) = r?;
                out.push((
                    rid,
                    decrypt_field_if_encrypted(Some(key), object_id, "rev_title", &rt)?,
                    decrypt_field_if_encrypted(Some(key), object_id, "rev_subtitle", &rs)?,
                    decrypt_field_if_encrypted(Some(key), object_id, "rev_properties", &rp)?,
                    decrypt_field_if_encrypted(Some(key), object_id, "rev_blocks", &rb)?,
                ));
            }
            out
        };

        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "UPDATE objects
             SET is_confidential = ?1, title = ?2, subtitle = ?3, properties_json = ?4,
                 excerpt = ?5, word_count = ?6, revision = revision + 1, updated_at = ?7
             WHERE id = ?8",
        )?
        .execute(params![
            if confidential { 1 } else { 0 },
            stored_title,
            stored_subtitle,
            stored_props,
            excerpt,
            word_count,
            now,
            object_id
        ])?;

        {
            let mut stmt = tx.prepare_cached(
                "UPDATE blocks SET content = ?1, props_json = ?2, updated_at = ?3 WHERE id = ?4",
            )?;
            for (bid, stored_content, stored_b_props) in &updated_blocks {
                stmt.execute(params![stored_content, stored_b_props, now, bid])?;
            }
        }
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE object_links SET context_snippet = ?1 WHERE id = ?2",
            )?;
            for (lid, plain_snip) in existing_links {
                let stored_snip = encrypt_field_if_conf(
                    confidential,
                    Some(key),
                    object_id,
                    "link_snippet",
                    &plain_snip,
                )?;
                stmt.execute(params![stored_snip, lid])?;
            }
        }
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE object_revisions
                 SET title = ?1, subtitle = ?2, properties_json = ?3, blocks_json = ?4, is_confidential = ?5, summary = ?6
                 WHERE id = ?7",
            )?;
            for (rid, rt, rs, rp, rb) in existing_revs {
                let st = encrypt_field_if_conf(confidential, Some(key), object_id, "rev_title", &rt)?;
                let ss = encrypt_field_if_conf(confidential, Some(key), object_id, "rev_subtitle", &rs)?;
                let sp = encrypt_field_if_conf(confidential, Some(key), object_id, "rev_properties", &rp)?;
                let sb = encrypt_field_if_conf(confidential, Some(key), object_id, "rev_blocks", &rb)?;
                let rev_summary = if confidential {
                    "[Encrypted revision]".to_string()
                } else {
                    let parsed: Vec<BlockInput> = serde_json::from_str(&rb).unwrap_or_default();
                    let preview: String = parsed
                        .iter()
                        .map(|b| strip_inline_markdown(&b.content))
                        .filter(|s| !s.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    truncate_snippet(&preview, 120)
                };
                stmt.execute(params![st, ss, sp, sb, if confidential { 1 } else { 0 }, rev_summary, rid])?;
            }
        }
        write_object_fts_conn(
            &tx,
            object_id,
            &current_summary.space_id,
            &current_summary.title,
            &current_summary.subtitle,
            &fts_body,
            confidential,
        )?;
        tx.commit()?;

        self.get_object_detail(object_id, Some(key))
    }

    pub fn save_object_blocks(
        &mut self,
        object_id: &str,
        blocks: Vec<BlockInput>,
        expected_revision: Option<i64>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<Block>> {
        self.save_object_blocks_inner(object_id, blocks, expected_revision, dek)?;
        self.load_blocks(object_id, dek)
    }

    pub fn save_object_blocks_detail(
        &mut self,
        object_id: &str,
        blocks: Vec<BlockInput>,
        expected_revision: Option<i64>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        self.save_object_blocks_inner(object_id, blocks, expected_revision, dek)?;
        self.get_object_detail(object_id, dek)
    }

    fn save_object_blocks_inner(
        &mut self,
        object_id: &str,
        blocks: Vec<BlockInput>,
        expected_revision: Option<i64>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<()> {
        let (space_id, is_confidential, current_rev, raw_title, raw_subtitle, raw_props): (
            String,
            bool,
            i64,
            String,
            String,
            String,
        ) = self
            .conn
            .prepare_cached(
                "SELECT space_id, is_confidential, revision, title, subtitle, properties_json FROM objects WHERE id = ?1",
            )?
            .query_row(params![object_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })?;

        if let Some(exp) = expected_revision
            && current_rev != exp
        {
            return Err(AppError::Conflict(
                "このオブジェクトは別のビューまたはパネルで更新されました。最新の内容を再読み込みしてください。".into(),
            ));
        }

        if is_confidential && dek.is_none() {
            return Err(AppError::VaultLocked);
        }

        // Load existing blocks once before mutation for diff-updates (preserves created_at) & revision history
        let existing_blocks = self.load_blocks(object_id, dek)?;
        let existing_props_strs: Vec<String> = existing_blocks
            .iter()
            .map(|b| serde_json::to_string(&b.props).unwrap_or_default())
            .collect();
        let existing_map: HashMap<&str, (&Block, &str)> = existing_blocks
            .iter()
            .zip(existing_props_strs.iter())
            .map(|(b, ps)| (b.id.as_str(), (b, ps.as_str())))
            .collect();

        let prepared = prepare_blocks_payload(object_id, is_confidential, dek, blocks)?;
        let now = now_iso();

        // Check whether block content actually changed compared to existing_blocks
        let blocks_changed = existing_blocks.len() != prepared.blocks.len()
            || existing_blocks
                .iter()
                .zip(existing_props_strs.iter())
                .zip(prepared.blocks.iter())
                .any(|((old, old_ps), new)| {
                    old.id != new.id
                        || old.position != new.position
                        || old.block_type != new.block_type
                        || old.content != new.plain_content
                        || old_ps != &new.plain_props
                });

        // Fast-path no-op: avoid revision bump, FTS5 rebuild, link churn, and FULL fsync when identical
        if !blocks_changed {
            return Ok(());
        }

        // Record periodic revision snapshot if existing non-empty blocks are being modified
        let should_snapshot = !existing_blocks.is_empty()
            && existing_blocks
                .iter()
                .any(|b| !b.content.trim().is_empty() || b.block_type != "paragraph")
            && self.should_record_revision(object_id)?;

        let rev_payload = if should_snapshot {
            let plain_title = decrypt_field_if_encrypted(dek, object_id, "title", &raw_title)?;
            let plain_sub = decrypt_field_if_encrypted(dek, object_id, "subtitle", &raw_subtitle)?;
            let plain_props = decrypt_field_if_encrypted(dek, object_id, "properties", &raw_props)?;
            let old_inputs: Vec<BlockInput> = existing_blocks
                .iter()
                .map(|b| BlockInput {
                    id: Some(b.id.clone()),
                    block_type: b.block_type.clone(),
                    content: b.content.clone(),
                    props: b.props.clone(),
                })
                .collect();
            let old_block_count = old_inputs.len() as i64;
            let old_blocks_json = serde_json::to_string(&old_inputs)?;
            let summary = if is_confidential {
                "[Encrypted revision]".to_string()
            } else {
                let preview: String = existing_blocks
                    .iter()
                    .map(|b| strip_inline_markdown(&b.content))
                    .filter(|s| !s.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                truncate_snippet(&preview, 120)
            };
            Some((
                encrypt_field_if_conf(is_confidential, dek, object_id, "rev_title", &plain_title)?,
                encrypt_field_if_conf(is_confidential, dek, object_id, "rev_subtitle", &plain_sub)?,
                encrypt_field_if_conf(is_confidential, dek, object_id, "rev_properties", &plain_props)?,
                encrypt_field_if_conf(is_confidential, dek, object_id, "rev_blocks", &old_blocks_json)?,
                old_block_count,
                summary,
            ))
        } else {
            None
        };

        // Precompute encrypted payloads only for inserted or modified blocks!
        let mut to_insert: Vec<(String, i64, String, String, String)> = Vec::new();
        let mut to_update: Vec<(String, i64, String, String, String)> = Vec::new();
        let mut kept_ids: HashSet<String> = HashSet::with_capacity(prepared.blocks.len());

        for b in prepared.blocks {
            kept_ids.insert(b.id.clone());
            if let Some(&(old, old_ps)) = existing_map.get(b.id.as_str()) {
                let unchanged = old.position == b.position
                    && old.block_type == b.block_type
                    && old.content == b.plain_content
                    && old_ps == b.plain_props;
                if unchanged {
                    continue;
                }
                let stored_content = encrypt_field_if_conf(
                    is_confidential,
                    dek,
                    object_id,
                    "block_content",
                    &b.plain_content,
                )?;
                let stored_props = encrypt_field_if_conf(
                    is_confidential,
                    dek,
                    object_id,
                    "block_props",
                    &b.plain_props,
                )?;
                to_update.push((
                    b.id,
                    b.position,
                    b.block_type,
                    stored_content,
                    stored_props,
                ));
            } else {
                let stored_content = encrypt_field_if_conf(
                    is_confidential,
                    dek,
                    object_id,
                    "block_content",
                    &b.plain_content,
                )?;
                let stored_props = encrypt_field_if_conf(
                    is_confidential,
                    dek,
                    object_id,
                    "block_props",
                    &b.plain_props,
                )?;
                to_insert.push((
                    b.id,
                    b.position,
                    b.block_type,
                    stored_content,
                    stored_props,
                ));
            }
        }

        let removed_ids: Vec<String> = existing_blocks
            .iter()
            .filter(|b| !kept_ids.contains(&b.id))
            .map(|b| b.id.clone())
            .collect();

        let sp = self.conn.savepoint()?;

        if let Some((rt, rs, rp, rb, block_cnt, summary)) = rev_payload {
            sp.prepare_cached(
                "INSERT INTO object_revisions
                 (id, object_id, revision, title, subtitle, properties_json, blocks_json, block_count, is_confidential, summary, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?
            .execute(params![
                new_id(),
                object_id,
                current_rev,
                rt,
                rs,
                rp,
                rb,
                block_cnt,
                if is_confidential { 1 } else { 0 },
                summary,
                now
            ])?;
            // Retain latest 30 revisions per object
            sp.prepare_cached(
                "DELETE FROM object_revisions
                 WHERE object_id = ?1 AND id NOT IN (
                     SELECT id FROM object_revisions WHERE object_id = ?1 ORDER BY created_at DESC LIMIT 30
                 )",
            )?
            .execute(params![object_id])?;
        }

        if !removed_ids.is_empty() {
            let mut stmt = sp.prepare_cached(
                "DELETE FROM blocks WHERE id = ?1 AND object_id = ?2",
            )?;
            for rid in &removed_ids {
                stmt.execute(params![rid, object_id])?;
            }
        }
        if !to_update.is_empty() {
            let mut stmt = sp.prepare_cached(
                "UPDATE blocks
                 SET position = ?1, block_type = ?2, content = ?3, props_json = ?4, updated_at = ?5
                 WHERE id = ?6 AND object_id = ?7",
            )?;
            for (bid, pos, btype, content, props_str) in &to_update {
                stmt.execute(params![pos, btype, content, props_str, now, bid, object_id])?;
            }
        }
        if !to_insert.is_empty() {
            let mut stmt = sp.prepare_cached(
                "INSERT INTO blocks (id, object_id, position, block_type, content, props_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (bid, pos, btype, content, props_str) in &to_insert {
                stmt.execute(params![bid, object_id, pos, btype, content, props_str, now, now])?;
            }
        }

        sync_object_links_conn(&sp, &space_id, object_id, prepared.extracted_links, &now)?;

        sp.prepare_cached(
            "UPDATE objects
             SET word_count = ?1, excerpt = ?2, revision = revision + 1, updated_at = ?3
             WHERE id = ?4",
        )?
        .execute(params![prepared.word_count, prepared.excerpt, now, object_id])?;

        // Write FTS5 directly from in-memory plaintext (zero redundant SELECT from objects/blocks!)
        write_object_fts_conn(
            &sp,
            object_id,
            &space_id,
            &raw_title,
            &raw_subtitle,
            &prepared.fts_body,
            is_confidential,
        )?;
        sp.commit()?;
        Ok(())
    }

    fn should_record_revision(&self, object_id: &str) -> AppResult<bool> {
        let last_ts: Option<String> = self
            .conn
            .prepare_cached(
                "SELECT created_at FROM object_revisions WHERE object_id = ?1 ORDER BY created_at DESC LIMIT 1",
            )?
            .query_row(params![object_id], |r| r.get(0))
            .optional()?;
        let Some(ts) = last_ts else {
            return Ok(true);
        };
        if let Ok(dt) = DateTime::parse_from_rfc3339(&ts) {
            let elapsed = (Utc::now() - dt.with_timezone(&Utc)).num_seconds();
            return Ok(elapsed >= 120);
        }
        Ok(true)
    }

    pub fn soft_delete_object(&mut self, object_id: &str) -> AppResult<()> {
        let now = now_iso();
        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "UPDATE objects SET deleted_at = ?1, pinned = 0, revision = revision + 1, updated_at = ?1 WHERE id = ?2",
        )?
        .execute(params![now, object_id])?;
        delete_object_fts_conn(&tx, object_id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn restore_object(&mut self, object_id: &str, dek: Option<&[u8; 32]>) -> AppResult<()> {
        let now = now_iso();
        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "UPDATE objects SET deleted_at = NULL, revision = revision + 1, updated_at = ?1 WHERE id = ?2",
        )?
        .execute(params![now, object_id])?;
        rebuild_object_fts_conn(&tx, object_id, dek)?;
        tx.commit()?;
        Ok(())
    }

    pub fn purge_object(&mut self, object_id: &str, dek: Option<&[u8; 32]>) -> AppResult<()> {
        let meta: Option<(String, Option<String>, bool)> = self
            .conn
            .prepare_cached("SELECT space_id, cover_media_id, is_confidential FROM objects WHERE id = ?1")?
            .query_row(params![object_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0))
            })
            .optional()?;
        let mut candidate_media: Vec<String> = Vec::new();
        let space_id_opt = if let Some((space_id, cover_id, is_conf)) = meta {
            if let Some(cid) = cover_id {
                candidate_media.push(cid);
            }
            if (!is_conf || dek.is_some())
                && let Ok(blocks) = self.load_blocks(object_id, dek)
            {
                for b in blocks {
                    if b.block_type == "image"
                        && let Some(mid) = b.props.get("mediaId").and_then(|v| v.as_str())
                    {
                        candidate_media.push(mid.to_string());
                    }
                }
            }
            Some(space_id)
        } else {
            None
        };

        let tx = self.conn.transaction()?;
        delete_object_fts_conn(&tx, object_id)?;
        tx.prepare_cached("DELETE FROM objects WHERE id = ?1")?
            .execute(params![object_id])?;
        let orphaned_shas = if let Some(space_id) = space_id_opt
            && !candidate_media.is_empty()
        {
            gc_orphaned_media_assets_conn(&tx, &space_id, &candidate_media, dek)?
        } else {
            Vec::new()
        };
        tx.commit()?;
        for sha in orphaned_shas {
            let _ = blob_store::delete_blob(&self.vault_dir, &sha);
        }
        Ok(())
    }

    pub fn load_blocks(&self, object_id: &str, dek: Option<&[u8; 32]>) -> AppResult<Vec<Block>> {
        load_blocks_conn(&self.conn, object_id, dek)
    }

    pub fn get_object_summary(
        &self,
        object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectSummary> {
        let raw = self
            .conn
            .prepare_cached(
                "SELECT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                        o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                        o.layout, o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                        o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                        (SELECT COUNT(*) FROM object_links l
                         JOIN objects src ON src.id = l.source_object_id
                         WHERE l.target_object_id = o.id AND src.deleted_at IS NULL) AS bl_cnt,
                        o.revision, o.created_day, o.created_at, o.updated_at
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.id = ?1",
            )?
            .query_row(params![object_id], map_raw_object_summary)?;
        let mut obj = finalize_object_summary(raw, dek)?;
        obj.tag_ids = self.load_object_tag_ids(&obj.id)?;
        obj.collection_ids = self.load_object_collection_ids(&obj.id)?;
        Ok(obj)
    }

    pub fn get_object_detail(
        &self,
        object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let object = self.get_object_summary(object_id, dek)?;
        let blocks = self.load_blocks(object_id, dek)?;
        let backlinks = self.get_backlinks(object_id, dek)?;
        let outgoing_links = self.get_outgoing_links(object_id, dek)?;
        Ok(ObjectDetail {
            object,
            blocks,
            backlinks,
            outgoing_links,
        })
    }

    pub fn get_backlinks(
        &self,
        target_object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<BacklinkItem>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT o.id, o.title, ot.name, ot.icon, ot.color, o.daily_date,
                    l.source_block_id, l.link_kind, l.context_snippet, o.updated_at, o.is_confidential
             FROM object_links l
             JOIN objects o ON o.id = l.source_object_id
             JOIN object_types ot ON ot.id = o.type_id
             WHERE l.target_object_id = ?1 AND o.deleted_at IS NULL
             ORDER BY o.updated_at DESC",
        )?;
        let rows = stmt.query_map(params![target_object_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, i64>(10)? != 0,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (src_id, raw_title, tname, ticon, tcolor, ddate, sbid, kind, raw_snip, updated, is_conf) = r?;
            let source_title = if is_conf && raw_title.starts_with(security::ENCRYPTED_PREFIX) {
                decrypt_field_or_placeholder(dek, &src_id, "title", &raw_title, "[Encrypted Object]")
            } else {
                raw_title
            };
            let context_snippet = if is_conf {
                decrypt_field_or_placeholder(
                    dek,
                    &src_id,
                    "link_snippet",
                    &raw_snip,
                    "[Encrypted confidential reference]",
                )
            } else {
                raw_snip
            };
            out.push(BacklinkItem {
                source_object_id: src_id,
                source_title,
                source_type_name: tname,
                source_type_icon: ticon,
                source_type_color: tcolor,
                source_daily_date: ddate,
                source_block_id: sbid,
                link_kind: kind,
                context_snippet,
                updated_at: updated,
            });
        }
        Ok(out)
    }

    pub fn get_outgoing_links(
        &self,
        source_object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<ObjectSummary>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                    o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                    o.layout, o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                    o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                    0 AS bl_cnt,
                    o.revision, o.created_day, o.created_at, o.updated_at
             FROM object_links l
             JOIN objects o ON o.id = l.target_object_id
             JOIN object_types ot ON ot.id = o.type_id
             WHERE l.source_object_id = ?1 AND o.deleted_at IS NULL
             ORDER BY o.title ASC",
        )?;
        let rows = stmt.query_map(params![source_object_id], map_raw_object_summary)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(finalize_object_summary(r?, dek)?);
        }
        self.hydrate_object_summaries(&mut out)?;
        Ok(out)
    }

    /// Hydrate tag_ids, collection_ids, and backlink_count ONLY for the given slice of objects
    /// using targeted `IN (...)` batch queries (zero duplicate String clones, zero full-space scans).
    pub(super) fn hydrate_object_summaries(&self, items: &mut [ObjectSummary]) -> AppResult<()> {
        if items.is_empty() {
            return Ok(());
        }
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        let mut tags_map: HashMap<String, Vec<String>> = HashMap::new();
        let mut cols_map: HashMap<String, Vec<String>> = HashMap::new();
        let mut bl_map: HashMap<String, i64> = HashMap::new();

        for chunk in ids.chunks(400) {
            let placeholders = (1..=chunk.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(",");

            {
                let sql = format!(
                    "SELECT object_id, tag_id FROM object_tags WHERE object_id IN ({placeholders})"
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                for r in rows {
                    let (oid, tid) = r?;
                    tags_map.entry(oid).or_default().push(tid);
                }
            }
            {
                let sql = format!(
                    "SELECT object_id, collection_id FROM collection_objects WHERE object_id IN ({placeholders})"
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                for r in rows {
                    let (oid, cid) = r?;
                    cols_map.entry(oid).or_default().push(cid);
                }
            }
            {
                let sql = format!(
                    "SELECT l.target_object_id, COUNT(*)
                     FROM object_links l
                     JOIN objects src ON src.id = l.source_object_id
                     WHERE l.target_object_id IN ({placeholders}) AND src.deleted_at IS NULL
                     GROUP BY l.target_object_id"
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter().copied()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })?;
                for r in rows {
                    let (oid, cnt) = r?;
                    bl_map.insert(oid, cnt);
                }
            }
        }

        for item in items.iter_mut() {
            if let Some(t) = tags_map.remove(&item.id) {
                item.tag_ids = t;
            }
            if let Some(c) = cols_map.remove(&item.id) {
                item.collection_ids = c;
            }
            item.backlink_count = bl_map.get(&item.id).copied().unwrap_or(0);
        }
        Ok(())
    }

    pub fn list_objects(
        &self,
        filter: ListObjectsFilter,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<ObjectSummary>> {
        let mut sql = String::from(
            "SELECT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                    o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                    o.layout, o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                    o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                    0 AS bl_cnt,
                    o.revision, o.created_day, o.created_at, o.updated_at
             FROM objects o
             JOIN object_types ot ON ot.id = o.type_id
             WHERE o.space_id = ?1",
        );

        let mut boxed_params: Vec<rusqlite::types::Value> =
            vec![rusqlite::types::Value::Text(filter.space_id.clone())];

        let include_deleted = filter.include_deleted.unwrap_or(false);
        if include_deleted {
            sql.push_str(" AND o.deleted_at IS NOT NULL");
        } else {
            sql.push_str(" AND o.deleted_at IS NULL");
        }

        if let Some(ref tid) = filter.type_id {
            boxed_params.push(rusqlite::types::Value::Text(tid.clone()));
            sql.push_str(&format!(" AND o.type_id = ?{}", boxed_params.len()));
        }
        if let Some(ref tag_id) = filter.tag_id {
            boxed_params.push(rusqlite::types::Value::Text(tag_id.clone()));
            sql.push_str(&format!(
                " AND EXISTS (SELECT 1 FROM object_tags otg WHERE otg.object_id = o.id AND otg.tag_id = ?{})",
                boxed_params.len()
            ));
        }
        if let Some(ref col_id) = filter.collection_id {
            boxed_params.push(rusqlite::types::Value::Text(col_id.clone()));
            sql.push_str(&format!(
                " AND EXISTS (SELECT 1 FROM collection_objects co WHERE co.object_id = o.id AND co.collection_id = ?{})",
                boxed_params.len()
            ));
        }
        if filter.pinned_only.unwrap_or(false) {
            sql.push_str(" AND o.pinned = 1");
        }
        if filter.confidential_only.unwrap_or(false) {
            sql.push_str(" AND o.is_confidential = 1");
        }

        let search_trimmed = filter
            .search
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());

        if let Some(trimmed) = search_trimmed {
            let unigram_terms: Vec<String> = trimmed
                .split_whitespace()
                .map(|t| t.replace('"', ""))
                .filter(|t| !t.is_empty())
                .map(|t| to_unigram_hex(&t))
                .filter(|h| !h.is_empty())
                .map(|h| format!("\"{h}\""))
                .collect();
            if !include_deleted && !unigram_terms.is_empty() && trimmed.chars().count() <= 160 {
                // Use the indexed NFKC unigram FTS5 table directly (covers title, subtitle, and full body with zero LIKE scans!)
                let uni_q = unigram_terms.join(" AND ");
                boxed_params.push(rusqlite::types::Value::Text(uni_q));
                let p_uni = boxed_params.len();
                if dek.is_some() {
                    sql.push_str(&format!(
                        " AND (o.is_confidential = 1 OR o.rowid IN (SELECT rowid FROM objects_fts_unigram WHERE space_id = ?1 AND objects_fts_unigram MATCH ?{p_uni}))"
                    ));
                } else {
                    sql.push_str(&format!(
                        " AND o.rowid IN (SELECT rowid FROM objects_fts_unigram WHERE space_id = ?1 AND objects_fts_unigram MATCH ?{p_uni})"
                    ));
                }
            } else {
                let pattern = format!("%{}%", trimmed.replace('%', "\\%").replace('_', "\\_"));
                boxed_params.push(rusqlite::types::Value::Text(pattern));
                let p_like = boxed_params.len();
                if dek.is_some() {
                    sql.push_str(&format!(
                        " AND (o.is_confidential = 1 OR o.title LIKE ?{p_like} ESCAPE '\\' OR o.subtitle LIKE ?{p_like} ESCAPE '\\' OR o.excerpt LIKE ?{p_like} ESCAPE '\\')"
                    ));
                } else {
                    sql.push_str(&format!(
                        " AND (o.title LIKE ?{p_like} ESCAPE '\\' OR o.subtitle LIKE ?{p_like} ESCAPE '\\' OR o.excerpt LIKE ?{p_like} ESCAPE '\\')"
                    ));
                }
            }
        }

        let order_col = match filter.sort_by.as_deref() {
            Some("created_at") => "o.created_at",
            Some("title") => "o.title COLLATE NOCASE",
            Some("word_count") => "o.word_count",
            Some("daily_date") => "COALESCE(o.daily_date, o.created_at)",
            _ => "o.updated_at",
        };
        let order_dir = match filter.sort_dir.as_deref() {
            Some("asc") => "ASC",
            _ => "DESC",
        };
        sql.push_str(&format!(" ORDER BY {order_col} {order_dir}"));

        let limit = filter.limit.unwrap_or(500).clamp(1, 2000) as usize;
        let offset = filter.offset.unwrap_or(0).max(0) as usize;
        // When searching with unlocked confidential objects, Rust-side filtering drops non-matching
        // confidential rows; deferring LIMIT/OFFSET prevents SQL LIMIT from truncating valid results.
        let defer_pagination = search_trimmed.is_some() && dek.is_some();
        let needs_post_title_sort = filter.sort_by.as_deref() == Some("title");
        if !defer_pagination {
            sql.push_str(&format!(" LIMIT {limit} OFFSET {offset}"));
        }

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(boxed_params), map_raw_object_summary)?;

        let search_norm = search_trimmed.map(normalize_search_text);
        let mut out = Vec::new();
        let mut skipped = 0usize;
        for r in rows {
            let obj = finalize_object_summary(r?, dek)?;
            if let Some(ref ql) = search_norm
                && obj.is_confidential
            {
                let matches_meta = normalize_search_text(&obj.title).contains(ql)
                    || normalize_search_text(&obj.subtitle).contains(ql);
                if !matches_meta {
                    let blocks = self.load_blocks(&obj.id, dek).unwrap_or_default();
                    let matches_body = blocks
                        .iter()
                        .any(|b| normalize_search_text(&b.content).contains(ql));
                    if !matches_body {
                        continue;
                    }
                }
            }
            if defer_pagination && !needs_post_title_sort {
                if skipped < offset {
                    skipped += 1;
                    continue;
                }
                out.push(obj);
                if out.len() >= limit {
                    break;
                }
            } else {
                out.push(obj);
            }
        }

        // Re-sort by decrypted title when sorting by title and confidential items exist
        if needs_post_title_sort && out.iter().any(|o| o.is_confidential) {
            out.sort_by(|a, b| {
                let cmp = a.title.to_lowercase().cmp(&b.title.to_lowercase());
                if order_dir == "ASC" { cmp } else { cmp.reverse() }
            });
        }
        if defer_pagination && needs_post_title_sort {
            out = out.into_iter().skip(offset).take(limit).collect();
        }

        self.hydrate_object_summaries(&mut out)?;
        Ok(out)
    }

    // ---------- Helpers ----------

    pub(super) fn load_object_tag_ids(&self, object_id: &str) -> AppResult<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT tag_id FROM object_tags WHERE object_id = ?1")?;
        let rows = stmt.query_map(params![object_id], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub(super) fn load_object_collection_ids(&self, object_id: &str) -> AppResult<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT collection_id FROM collection_objects WHERE object_id = ?1")?;
        let rows = stmt.query_map(params![object_id], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }
}
