use rusqlite::params;

use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;

use super::helpers::{
    decrypt_field_if_encrypted, encrypt_field_if_conf, map_template_row, new_id, now_iso,
    prepare_blocks_payload, strip_mention_markup, sync_object_links_conn, truncate_snippet,
};
use super::search::write_object_fts_conn;
use super::Database;

impl Database {
    // ---------- Object Revision History ----------

    pub fn list_object_revisions(
        &self,
        object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<ObjectRevision>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, object_id, revision, title, subtitle, block_count, is_confidential, summary, created_at
             FROM object_revisions
             WHERE object_id = ?1
             ORDER BY created_at DESC
             LIMIT 30",
        )?;
        let rows = stmt.query_map(params![object_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)? != 0,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (id, oid, rev, raw_t, raw_s, block_cnt, is_conf, summary, created_at) = r?;
            if is_conf && dek.is_none() {
                return Err(AppError::VaultLocked);
            }
            let title = decrypt_field_if_encrypted(dek, &oid, "rev_title", &raw_t)?;
            let subtitle = decrypt_field_if_encrypted(dek, &oid, "rev_subtitle", &raw_s)?;
            out.push(ObjectRevision {
                id,
                object_id: oid,
                revision: rev,
                title,
                subtitle,
                summary,
                block_count: block_cnt.max(0) as usize,
                created_at,
            });
        }
        Ok(out)
    }

    pub fn restore_object_revision(
        &mut self,
        object_id: &str,
        revision_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let (raw_t, raw_s, raw_p, raw_b, rev_conf): (String, String, String, String, bool) = self
            .conn
            .prepare_cached(
                "SELECT title, subtitle, properties_json, blocks_json, is_confidential
                 FROM object_revisions
                 WHERE id = ?1 AND object_id = ?2",
            )?
            .query_row(params![revision_id, object_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get::<_, i64>(4)? != 0,
                ))
            })?;
        let (space_id, obj_conf, cur_rev): (String, bool, i64) = self
            .conn
            .prepare_cached(
                "SELECT space_id, is_confidential, revision FROM objects WHERE id = ?1",
            )?
            .query_row(params![object_id], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?))
            })?;
        if (rev_conf || obj_conf) && dek.is_none() {
            return Err(AppError::VaultLocked);
        }

        let target_title = decrypt_field_if_encrypted(dek, object_id, "rev_title", &raw_t)?;
        let target_subtitle = decrypt_field_if_encrypted(dek, object_id, "rev_subtitle", &raw_s)?;
        let target_props_str =
            decrypt_field_if_encrypted(dek, object_id, "rev_properties", &raw_p)?;
        let target_blocks_str =
            decrypt_field_if_encrypted(dek, object_id, "rev_blocks", &raw_b)?;
        let target_blocks: Vec<BlockInput> = serde_json::from_str(&target_blocks_str)?;

        // Always capture mandatory pre-restore safety checkpoint of current state (bypassing 120s throttle)
        let cur_summary = self.get_object_summary(object_id, dek)?;
        let cur_blocks = self.load_blocks(object_id, dek)?;
        let cur_props_str = serde_json::to_string(&cur_summary.properties)?;
        let cur_block_inputs: Vec<BlockInput> = cur_blocks
            .iter()
            .map(|b| BlockInput {
                id: Some(b.id.clone()),
                block_type: b.block_type.clone(),
                content: b.content.clone(),
                props: b.props.clone(),
            })
            .collect();
        let cur_blocks_json = serde_json::to_string(&cur_block_inputs)?;
        let checkpoint_summary = if obj_conf {
            "[Encrypted revision]".to_string()
        } else {
            let preview: String = cur_blocks
                .iter()
                .map(|b| strip_mention_markup(&b.content))
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            truncate_snippet(&format!("復元前: {preview}"), 120)
        };
        let cp_title = encrypt_field_if_conf(obj_conf, dek, object_id, "rev_title", &cur_summary.title)?;
        let cp_sub = encrypt_field_if_conf(obj_conf, dek, object_id, "rev_subtitle", &cur_summary.subtitle)?;
        let cp_props = encrypt_field_if_conf(obj_conf, dek, object_id, "rev_properties", &cur_props_str)?;
        let cp_blocks = encrypt_field_if_conf(obj_conf, dek, object_id, "rev_blocks", &cur_blocks_json)?;

        let stored_title = encrypt_field_if_conf(obj_conf, dek, object_id, "title", &target_title)?;
        let stored_sub = encrypt_field_if_conf(obj_conf, dek, object_id, "subtitle", &target_subtitle)?;
        let stored_props = encrypt_field_if_conf(obj_conf, dek, object_id, "properties", &target_props_str)?;

        let prepared = prepare_blocks_payload(object_id, obj_conf, dek, target_blocks)?;
        let mut stored_blocks = Vec::with_capacity(prepared.blocks.len());
        for b in prepared.blocks {
            let stored_content =
                encrypt_field_if_conf(obj_conf, dek, object_id, "block_content", &b.plain_content)?;
            let stored_b_props =
                encrypt_field_if_conf(obj_conf, dek, object_id, "block_props", &b.plain_props)?;
            stored_blocks.push((
                b.id,
                b.position,
                b.block_type,
                stored_content,
                stored_b_props,
            ));
        }
        let now = now_iso();

        // Single atomic transaction for checkpoint + meta + blocks + links + FTS5
        let cur_block_count = cur_block_inputs.len() as i64;
        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "INSERT INTO object_revisions
             (id, object_id, revision, title, subtitle, properties_json, blocks_json, block_count, is_confidential, summary, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?
        .execute(params![
            new_id(),
            object_id,
            cur_rev,
            cp_title,
            cp_sub,
            cp_props,
            cp_blocks,
            cur_block_count,
            if obj_conf { 1 } else { 0 },
            checkpoint_summary,
            now
        ])?;
        tx.prepare_cached(
            "DELETE FROM object_revisions
             WHERE object_id = ?1 AND id NOT IN (
                 SELECT id FROM object_revisions WHERE object_id = ?1 ORDER BY created_at DESC LIMIT 30
             )",
        )?
        .execute(params![object_id])?;
        tx.prepare_cached(
            "UPDATE objects
             SET title = ?1, subtitle = ?2, properties_json = ?3, word_count = ?4, excerpt = ?5,
                 revision = revision + 1, updated_at = ?6
             WHERE id = ?7",
        )?
        .execute(params![
            stored_title,
            stored_sub,
            stored_props,
            prepared.word_count,
            prepared.excerpt,
            now,
            object_id
        ])?;
        tx.prepare_cached("DELETE FROM blocks WHERE object_id = ?1")?
            .execute(params![object_id])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO blocks (id, object_id, position, block_type, content, props_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for (bid, pos, btype, content, props_str) in &stored_blocks {
                stmt.execute(params![bid, object_id, pos, btype, content, props_str, now, now])?;
            }
        }
        sync_object_links_conn(&tx, &space_id, object_id, prepared.extracted_links, &now)?;
        write_object_fts_conn(
            &tx,
            object_id,
            &space_id,
            &target_title,
            &target_subtitle,
            &prepared.fts_body,
            obj_conf,
        )?;
        tx.commit()?;

        self.get_object_detail(object_id, dek)
    }

    // ---------- Object Templates ----------

    pub fn list_templates(
        &self,
        space_id: &str,
        type_id: Option<&str>,
    ) -> AppResult<Vec<ObjectTemplate>> {
        let mut out = Vec::new();
        if let Some(tid) = type_id {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, space_id, type_id, name, description, icon, default_title, subtitle, properties_json, blocks_json, created_at, updated_at
                 FROM object_templates WHERE space_id = ?1 AND type_id = ?2 ORDER BY name ASC",
            )?;
            for r in stmt.query_map(params![space_id, tid], map_template_row)? {
                out.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare_cached(
                "SELECT id, space_id, type_id, name, description, icon, default_title, subtitle, properties_json, blocks_json, created_at, updated_at
                 FROM object_templates WHERE space_id = ?1 ORDER BY name ASC",
            )?;
            for r in stmt.query_map(params![space_id], map_template_row)? {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn upsert_template(&self, input: UpsertTemplateInput) -> AppResult<ObjectTemplate> {
        let name = security::validate_non_empty(&input.name, 80, "template name")?;
        let icon = security::validate_non_empty(&input.icon, 40, "icon")?;
        security::validate_text_len(&input.description, 400, "description")?;
        security::validate_text_len(&input.default_title, 240, "default title")?;
        security::validate_text_len(&input.subtitle, 500, "subtitle")?;
        let props_str = serde_json::to_string(&input.properties)?;
        let blocks_str = serde_json::to_string(&input.blocks)?;
        let now = now_iso();

        let id = if let Some(tid) = input.id {
            let changed = self.conn.execute(
                "UPDATE object_templates
                 SET type_id = ?1, name = ?2, description = ?3, icon = ?4, default_title = ?5,
                     subtitle = ?6, properties_json = ?7, blocks_json = ?8, updated_at = ?9
                 WHERE id = ?10 AND space_id = ?11",
                params![
                    input.type_id,
                    name,
                    input.description.trim(),
                    icon,
                    input.default_title.trim(),
                    input.subtitle.trim(),
                    props_str,
                    blocks_str,
                    now,
                    tid,
                    input.space_id
                ],
            )?;
            if changed == 0 {
                return Err(AppError::NotFound("template".into()));
            }
            tid
        } else {
            let tid = new_id();
            self.conn.execute(
                "INSERT INTO object_templates
                 (id, space_id, type_id, name, description, icon, default_title, subtitle, properties_json, blocks_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    tid,
                    input.space_id,
                    input.type_id,
                    name,
                    input.description.trim(),
                    icon,
                    input.default_title.trim(),
                    input.subtitle.trim(),
                    props_str,
                    blocks_str,
                    now,
                    now
                ],
            )?;
            tid
        };

        let mut stmt = self.conn.prepare_cached(
            "SELECT id, space_id, type_id, name, description, icon, default_title, subtitle, properties_json, blocks_json, created_at, updated_at
             FROM object_templates WHERE id = ?1 AND space_id = ?2",
        )?;
        Ok(stmt.query_row(params![id, input.space_id], map_template_row)?)
    }

    pub fn delete_template(&self, template_id: &str) -> AppResult<()> {
        self.conn.execute(
            "DELETE FROM object_templates WHERE id = ?1",
            params![template_id],
        )?;
        Ok(())
    }

    pub fn create_object_from_template(
        &mut self,
        template_id: &str,
        title_override: Option<String>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let tpl: ObjectTemplate = self
            .conn
            .prepare_cached(
                "SELECT id, space_id, type_id, name, description, icon, default_title, subtitle, properties_json, blocks_json, created_at, updated_at
                 FROM object_templates WHERE id = ?1",
            )?
            .query_row(params![template_id], map_template_row)?;

        let title = title_override
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                if tpl.default_title.trim().is_empty() {
                    None
                } else {
                    Some(tpl.default_title.clone())
                }
            })
            .unwrap_or_else(|| tpl.name.clone());

        let fresh_blocks: Vec<BlockInput> = tpl
            .blocks
            .into_iter()
            .map(|b| BlockInput {
                id: None,
                block_type: b.block_type,
                content: b.content,
                props: b.props,
            })
            .collect();

        self.create_object(
            CreateObjectInput {
                space_id: tpl.space_id,
                type_id: tpl.type_id,
                title,
                subtitle: if tpl.subtitle.is_empty() {
                    None
                } else {
                    Some(tpl.subtitle)
                },
                icon: Some(tpl.icon),
                cover_color: None,
                cover_media_id: None,
                layout: None,
                daily_date: None,
                properties: Some(tpl.properties),
                tag_ids: None,
                collection_ids: None,
                initial_blocks: if fresh_blocks.is_empty() {
                    None
                } else {
                    Some(fresh_blocks)
                },
            },
            dek,
        )
    }
}
