use rusqlite::params;

use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;
use crate::sync_primitives::{record_sync_change_conn, ChangeOp};

use super::helpers::{
    decrypt_field_if_encrypted, encrypt_field_if_conf, map_template_row, new_id, now_iso,
    prepare_blocks_payload, strip_mention_markup, sync_object_links_conn, truncate_snippet,
};
use super::media::{
    extract_object_asset_slots, sync_object_asset_refs_conn, sync_revision_asset_refs_conn,
    sync_template_asset_refs_conn, PreparedBlockRef,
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
            "SELECT id, object_id, revision, title, subtitle, block_count, is_confidential,
                    is_conflict_backup, summary, created_at
             FROM object_revisions
             WHERE object_id = ?1
             ORDER BY is_conflict_backup DESC, created_at DESC
             LIMIT 50",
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
                r.get::<_, i64>(7)? != 0,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (id, oid, rev, raw_t, raw_s, block_cnt, is_conf, is_conflict, summary, created_at) =
                r?;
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
                is_conflict_backup: is_conflict,
                created_at,
            });
        }
        Ok(out)
    }

    /// Clear conflict-backup protection flags on an object's revisions after user review.
    pub fn dismiss_conflict_revisions(&mut self, object_id: &str) -> AppResult<()> {
        self.conn.execute(
            "UPDATE object_revisions SET is_conflict_backup = 0 WHERE object_id = ?1 AND is_conflict_backup = 1",
            params![object_id],
        )?;
        Ok(())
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
        let (space_id, obj_conf, cur_rev, cover_media_id): (
            String,
            bool,
            i64,
            Option<String>,
        ) = self
            .conn
            .prepare_cached(
                "SELECT space_id, is_confidential, revision, cover_media_id FROM objects WHERE id = ?1",
            )?
            .query_row(params![object_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get(2)?,
                    r.get(3)?,
                ))
            })?;
        if (rev_conf || obj_conf) && dek.is_none() {
            return Err(AppError::VaultLocked);
        }

        let target_title = decrypt_field_if_encrypted(dek, object_id, "rev_title", &raw_t)?;
        let target_subtitle = decrypt_field_if_encrypted(dek, object_id, "rev_subtitle", &raw_s)?;
        let target_props_str =
            decrypt_field_if_encrypted(dek, object_id, "rev_properties", &raw_p)?;
        let target_props_val: serde_json::Value =
            serde_json::from_str(&target_props_str).unwrap_or_else(|_| serde_json::json!({}));
        let target_blocks_str =
            decrypt_field_if_encrypted(dek, object_id, "rev_blocks", &raw_b)?;
        let target_blocks: Vec<BlockInput> = serde_json::from_str(&target_blocks_str)?;

        // Always capture mandatory pre-restore safety checkpoint of current state
        let cur_summary = self.get_object_summary(object_id, dek)?;
        let cur_blocks = self.load_blocks(object_id, dek)?;
        let cur_props_str = serde_json::to_string(&cur_summary.properties)?;
        let cur_block_inputs: Vec<BlockInput> = cur_blocks
            .iter()
            .map(|b| BlockInput {
                id: Some(b.id.clone()),
                sort_key: Some(b.sort_key.clone()),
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
        let cp_title =
            encrypt_field_if_conf(obj_conf, dek, object_id, "rev_title", &cur_summary.title)?;
        let cp_sub = encrypt_field_if_conf(
            obj_conf,
            dek,
            object_id,
            "rev_subtitle",
            &cur_summary.subtitle,
        )?;
        let cp_props =
            encrypt_field_if_conf(obj_conf, dek, object_id, "rev_properties", &cur_props_str)?;
        let cp_blocks =
            encrypt_field_if_conf(obj_conf, dek, object_id, "rev_blocks", &cur_blocks_json)?;

        let stored_title =
            encrypt_field_if_conf(obj_conf, dek, object_id, "title", &target_title)?;
        let stored_sub =
            encrypt_field_if_conf(obj_conf, dek, object_id, "subtitle", &target_subtitle)?;
        let stored_props =
            encrypt_field_if_conf(obj_conf, dek, object_id, "properties", &target_props_str)?;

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
                b.sort_key,
                b.block_type,
                stored_content,
                stored_b_props,
                b.plain_props,
            ));
        }
        let now = now_iso();
        let hlc = self.hlc.tick();

        let cur_block_count = cur_block_inputs.len() as i64;
        let cp_rev_id = new_id();
        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "INSERT INTO object_revisions
             (id, object_id, revision, title, subtitle, properties_json, blocks_json, block_count, is_confidential, is_conflict_backup, summary, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11)",
        )?
        .execute(params![
            &cp_rev_id,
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
        sync_revision_asset_refs_conn(
            &tx,
            &space_id,
            &cp_rev_id,
            obj_conf,
            cover_media_id.as_deref(),
            &cur_props_str,
            &cur_block_inputs,
        )?;
        // Never prune unreviewed `is_conflict_backup = 1` revisions during 30-item rotation!
        tx.prepare_cached(
            "DELETE FROM object_revisions
             WHERE object_id = ?1 AND is_conflict_backup = 0 AND id NOT IN (
                 SELECT id FROM object_revisions
                 WHERE object_id = ?1 AND is_conflict_backup = 0
                 ORDER BY created_at DESC LIMIT 30
             )",
        )?
        .execute(params![object_id])?;

        // Mark restored revision as reviewed if it was a conflict backup
        tx.execute(
            "UPDATE object_revisions SET is_conflict_backup = 0 WHERE id = ?1",
            params![revision_id],
        )?;

        tx.prepare_cached(
            "UPDATE objects
             SET title = ?1, subtitle = ?2, properties_json = ?3, word_count = ?4, excerpt = ?5,
                 revision = revision + 1, hlc = ?6, updated_at = ?7
             WHERE id = ?8",
        )?
        .execute(params![
            stored_title,
            stored_sub,
            stored_props,
            prepared.word_count,
            prepared.excerpt,
            &hlc,
            now,
            object_id
        ])?;

        // Record tombstones for removed blocks before replacing
        let old_block_ids: Vec<String> = {
            let mut st = tx.prepare_cached("SELECT id FROM blocks WHERE object_id = ?1")?;
            let rows = st.query_map(params![object_id], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let new_id_set: std::collections::HashSet<&str> = stored_blocks
            .iter()
            .map(|(bid, ..)| bid.as_str())
            .collect();
        for obid in old_block_ids {
            if !new_id_set.contains(obid.as_str()) {
                record_sync_change_conn(
                    &tx,
                    "block",
                    &obid,
                    Some(&space_id),
                    ChangeOp::Delete,
                    &hlc,
                )?;
            }
        }

        tx.prepare_cached("DELETE FROM blocks WHERE object_id = ?1")?
            .execute(params![object_id])?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO blocks (id, object_id, position, sort_key, block_type, content, props_json, hlc, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;
            for (bid, pos, skey, btype, content, props_str, _) in &stored_blocks {
                stmt.execute(params![
                    bid, object_id, pos, skey, btype, content, props_str, &hlc, now, now
                ])?;
                record_sync_change_conn(
                    &tx,
                    "block",
                    bid,
                    Some(&space_id),
                    ChangeOp::Upsert,
                    &hlc,
                )?;
            }
        }

        let block_refs: Vec<PreparedBlockRef<'_>> = stored_blocks
            .iter()
            .map(|(bid, _, _, btype, _, _, plain_p)| PreparedBlockRef {
                id: bid.as_str(),
                block_type: btype.as_str(),
                plain_props: plain_p.as_str(),
            })
            .collect();
        let desired_slots = extract_object_asset_slots(
            cover_media_id.as_deref(),
            &target_props_val,
            &block_refs,
        );
        sync_object_asset_refs_conn(
            &tx,
            &space_id,
            object_id,
            obj_conf,
            &desired_slots,
            &hlc,
        )?;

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
        record_sync_change_conn(
            &tx,
            "object",
            object_id,
            Some(&space_id),
            ChangeOp::Upsert,
            &hlc,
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

    pub fn upsert_template(&mut self, input: UpsertTemplateInput) -> AppResult<ObjectTemplate> {
        let name = security::validate_non_empty(&input.name, 80, "template name")?;
        let icon = security::validate_non_empty(&input.icon, 40, "icon")?;
        security::validate_text_len(&input.description, 400, "description")?;
        security::validate_text_len(&input.default_title, 240, "default title")?;
        security::validate_text_len(&input.subtitle, 500, "subtitle")?;
        let props_str = serde_json::to_string(&input.properties)?;
        let blocks_str = serde_json::to_string(&input.blocks)?;
        let now = now_iso();
        let hlc = self.hlc.tick();

        let tx = self.conn.transaction()?;
        let id = if let Some(tid) = input.id {
            let changed = tx.execute(
                "UPDATE object_templates
                 SET type_id = ?1, name = ?2, description = ?3, icon = ?4, default_title = ?5,
                     subtitle = ?6, properties_json = ?7, blocks_json = ?8, hlc = ?9, updated_at = ?10
                 WHERE id = ?11 AND space_id = ?12",
                params![
                    input.type_id,
                    name,
                    input.description.trim(),
                    icon,
                    input.default_title.trim(),
                    input.subtitle.trim(),
                    props_str,
                    blocks_str,
                    &hlc,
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
            tx.execute(
                "INSERT INTO object_templates
                 (id, space_id, type_id, name, description, icon, default_title, subtitle, properties_json, blocks_json, hlc, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
                    &hlc,
                    now,
                    now
                ],
            )?;
            tid
        };

        sync_template_asset_refs_conn(
            &tx,
            &input.space_id,
            &id,
            &input.properties,
            &input.blocks,
        )?;
        record_sync_change_conn(
            &tx,
            "object_template",
            &id,
            Some(&input.space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        tx.commit()?;

        let mut stmt = self.conn.prepare_cached(
            "SELECT id, space_id, type_id, name, description, icon, default_title, subtitle, properties_json, blocks_json, created_at, updated_at
             FROM object_templates WHERE id = ?1 AND space_id = ?2",
        )?;
        Ok(stmt.query_row(params![id, input.space_id], map_template_row)?)
    }

    pub fn delete_template(&mut self, template_id: &str) -> AppResult<()> {
        let space_id: Option<String> = self
            .conn
            .prepare_cached("SELECT space_id FROM object_templates WHERE id = ?1")?
            .query_row(params![template_id], |r| r.get(0))
            .ok();
        let hlc = self.hlc.tick();
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM object_templates WHERE id = ?1",
            params![template_id],
        )?;
        record_sync_change_conn(
            &tx,
            "object_template",
            template_id,
            space_id.as_deref(),
            ChangeOp::Delete,
            &hlc,
        )?;
        tx.commit()?;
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
                sort_key: None,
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
