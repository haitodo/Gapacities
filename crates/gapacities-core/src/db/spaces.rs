use std::collections::{HashMap, HashSet};

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::blob_store;
use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;
use crate::sync_primitives::{
    compact_unpaired_tombstones_conn, record_sync_change_conn, ChangeOp,
};

use super::helpers::{map_object_type_row, new_id, now_iso, slugify};
use super::search::{delete_object_fts_by_rowid_conn, delete_object_fts_conn};
use super::Database;

const APP_SETTING_ACTIVE_SPACE_ID: &str = "activeSpaceId";
const APP_SETTING_WORKSPACE_SESSION: &str = "workspaceSession";

fn resolve_persisted_active_space_id<'a>(
    app_settings: &'a HashMap<String, Value>,
    spaces: &[Space],
) -> Option<&'a str> {
    let from_active = app_settings
        .get(APP_SETTING_ACTIVE_SPACE_ID)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|sid| !sid.is_empty() && spaces.iter().any(|sp| sp.id == *sid));
    if from_active.is_some() {
        return from_active;
    }

    app_settings
        .get(APP_SETTING_WORKSPACE_SESSION)
        .and_then(|v| v.get("spaceId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|sid| !sid.is_empty() && spaces.iter().any(|sp| sp.id == *sid))
}

impl Database {
    // ---------- Spaces ----------

    pub fn list_spaces(&self) -> AppResult<Vec<Space>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, name, icon, color, description, created_at, updated_at
             FROM spaces ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Space {
                id: row.get(0)?,
                name: row.get(1)?,
                icon: row.get(2)?,
                color: row.get(3)?,
                description: row.get(4)?,
                created_at: row.get(5)?,
                updated_at: row.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn create_space(&mut self, input: CreateSpaceInput) -> AppResult<Space> {
        let name = security::validate_non_empty(&input.name, 80, "space name")?;
        let color = security::validate_color(&input.color)?;
        security::validate_text_len(&input.description, 400, "description")?;
        let icon = security::validate_non_empty(&input.icon, 40, "icon")?;
        let desc = input.description.trim().to_string();

        let id = new_id();
        let now = now_iso();
        let hlc = self.hlc.tick();
        self.conn.execute_batch("BEGIN IMMEDIATE;")?;
        let res = (|| -> AppResult<()> {
            self.conn.execute(
                "INSERT INTO spaces (id, name, icon, color, description, hlc, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, name, icon, color, desc, &hlc, now, now],
            )?;
            record_sync_change_conn(&self.conn, "space", &id, Some(&id), ChangeOp::Upsert, &hlc)?;
            self.seed_default_object_types(&id)?;
            Ok(())
        })();
        match res {
            Ok(()) => self.conn.execute_batch("COMMIT;")?,
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK;");
                return Err(e);
            }
        }
        Ok(Space {
            id,
            name,
            icon,
            color,
            description: desc,
            created_at: now.clone(),
            updated_at: now,
        })
    }

    pub fn update_space(&self, input: UpdateSpaceInput) -> AppResult<Space> {
        let name = security::validate_non_empty(&input.name, 80, "space name")?;
        let color = security::validate_color(&input.color)?;
        security::validate_text_len(&input.description, 400, "description")?;
        let icon = security::validate_non_empty(&input.icon, 40, "icon")?;
        let desc = input.description.trim().to_string();
        let now = now_iso();
        let hlc = self.hlc.tick();
        let changed = self.conn.execute(
            "UPDATE spaces SET name = ?1, icon = ?2, color = ?3, description = ?4, hlc = ?5, updated_at = ?6 WHERE id = ?7",
            params![name, icon, color, desc, &hlc, now, input.id],
        )?;
        if changed == 0 {
            return Err(AppError::NotFound("space".into()));
        }
        record_sync_change_conn(
            &self.conn,
            "space",
            &input.id,
            Some(&input.id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        let created_at: String = self.conn.query_row(
            "SELECT created_at FROM spaces WHERE id = ?1",
            params![input.id],
            |r| r.get(0),
        )?;
        Ok(Space {
            id: input.id,
            name,
            icon,
            color,
            description: desc,
            created_at,
            updated_at: now,
        })
    }

    pub fn get_space_deletion_summary(&self, space_id: &str) -> AppResult<SpaceDeletionSummary> {
        let clean_space = security::validate_non_empty(space_id, 80, "spaceId")?;
        let space_name: String = self
            .conn
            .prepare_cached("SELECT name FROM spaces WHERE id = ?1")?
            .query_row(params![&clean_space], |r| r.get(0))
            .optional()?
            .ok_or_else(|| AppError::NotFound("space".into()))?;

        let (
            total_spaces,
            object_count,
            trash_count,
            custom_type_count,
            tag_count,
            collection_count,
            template_count,
            file_asset_count,
            blob_disk_bytes,
        ): (i64, i64, i64, i64, i64, i64, i64, i64, i64) = self
            .conn
            .prepare_cached(
                "SELECT
                    (SELECT COUNT(*) FROM spaces),
                    (SELECT COUNT(*) FROM objects WHERE space_id = ?1 AND deleted_at IS NULL),
                    (SELECT COUNT(*) FROM objects WHERE space_id = ?1 AND deleted_at IS NOT NULL),
                    (SELECT COUNT(*) FROM object_types WHERE space_id = ?1 AND is_builtin = 0),
                    (SELECT COUNT(*) FROM tags WHERE space_id = ?1),
                    (SELECT COUNT(*) FROM collections WHERE space_id = ?1),
                    (SELECT COUNT(*) FROM object_templates WHERE space_id = ?1),
                    (SELECT COUNT(*) FROM file_assets WHERE space_id = ?1),
                    COALESCE((SELECT SUM(disk_len) FROM blobs WHERE space_id = ?1 AND state = 'ready'), 0)",
            )?
            .query_row(params![&clean_space], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            })?;

        Ok(SpaceDeletionSummary {
            space_id: clean_space,
            space_name,
            total_spaces,
            can_delete: total_spaces > 1,
            object_count,
            trash_count,
            custom_type_count,
            tag_count,
            collection_count,
            template_count,
            file_asset_count,
            blob_disk_bytes: blob_disk_bytes.max(0),
        })
    }

    /// Permanently delete a space and all of its objects, templates, taxonomy, and file metadata.
    ///
    /// Safety guarantees:
    /// - Rejects deleting the last remaining space in the vault.
    /// - Requires `confirm_name` to match the space's exact name (GitHub-style confirmation).
    /// - Deletes dependent rows in FK-safe order (`ON DELETE RESTRICT` edges respected).
    /// - Removes all FTS5 index entries belonging to the space and updates persisted `activeSpaceId`
    ///   / `workspaceSession` settings when they pointed at the deleted space.
    /// - Unlinks physical `.gblob` files ONLY when `snapshot_retained_blobs` was verified cleanly
    ///   (`Some(...)`) and no snapshot, active lease or pending upload needs the file.
    pub fn delete_space(
        &mut self,
        input: DeleteSpaceInput,
        snapshot_retained_blobs: Option<&HashSet<String>>,
        active_lease_blobs: &HashSet<String>,
    ) -> AppResult<DeleteSpaceResult> {
        let clean_space = security::validate_non_empty(&input.space_id, 80, "spaceId")?;
        let space_name: String = self
            .conn
            .prepare_cached("SELECT name FROM spaces WHERE id = ?1")?
            .query_row(params![&clean_space], |r| r.get(0))
            .optional()?
            .ok_or_else(|| AppError::NotFound("space".into()))?;

        let total_spaces: i64 = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM spaces")?
            .query_row([], |r| r.get(0))?;
        if total_spaces <= 1 {
            return Err(AppError::Validation(
                "最後のスペースは削除できません。削除するには別のスペースを作成してください。".into(),
            ));
        }

        if input.confirm_name != space_name {
            return Err(AppError::Validation(
                "確認用のスペース名が一致しません。正確なスペース名を入力してください。".into(),
            ));
        }

        let next_space_id: String = self
            .conn
            .prepare_cached(
                "SELECT id FROM spaces WHERE id != ?1 ORDER BY created_at ASC LIMIT 1",
            )?
            .query_row(params![&clean_space], |r| r.get(0))
            .optional()?
            .ok_or_else(|| AppError::Validation("切り替え先のスペースが見つかりません。".into()))?;

        let object_rows: Vec<(i64, String)> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT rowid, id FROM objects WHERE space_id = ?1")?;
            let rows = stmt.query_map(params![&clean_space], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let block_ids: Vec<String> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT b.id FROM blocks b JOIN objects o ON o.id = b.object_id WHERE o.space_id = ?1",
            )?;
            let rows = stmt.query_map(params![&clean_space], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let type_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT id FROM object_types WHERE space_id = ?1")?;
            let rows = stmt.query_map(params![&clean_space], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let tag_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT id FROM tags WHERE space_id = ?1")?;
            let rows = stmt.query_map(params![&clean_space], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let collection_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT id FROM collections WHERE space_id = ?1")?;
            let rows = stmt.query_map(params![&clean_space], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let template_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT id FROM object_templates WHERE space_id = ?1")?;
            let rows = stmt.query_map(params![&clean_space], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let query_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT id FROM saved_queries WHERE space_id = ?1")?;
            let rows = stmt.query_map(params![&clean_space], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let asset_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT id FROM file_assets WHERE space_id = ?1")?;
            let rows = stmt.query_map(params![&clean_space], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let blob_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT blob_id FROM blobs WHERE space_id = ?1")?;
            let rows = stmt.query_map(params![&clean_space], |r| r.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let pending_uploads = self.pending_sync_blobs()?;
        let removed_objects = object_rows.len() as i64;
        let removed_file_assets = asset_ids.len() as i64;
        let hlc = self.hlc.tick();
        let now = now_iso();

        let tx = self.conn.transaction()?;
        for (rowid, _) in &object_rows {
            delete_object_fts_by_rowid_conn(&tx, *rowid)?;
        }
        // Defensively scrub any stray FTS5 entries scoped to this space
        tx.prepare_cached("DELETE FROM objects_fts_trigram WHERE space_id = ?1")?
            .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM objects_fts_unicode WHERE space_id = ?1")?
            .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM objects_fts_unigram WHERE space_id = ?1")?
            .execute(params![&clean_space])?;

        // Respect all `ON DELETE RESTRICT` foreign-key edges in deterministic order:
        // 1. Break object_types <-> object_templates reference cycle
        tx.prepare_cached(
            "UPDATE object_types SET default_template_id = NULL WHERE space_id = ?1",
        )?
        .execute(params![&clean_space])?;

        // 2. Remove objects & templates first so their `*_asset_refs` rows cascade away
        //    (unlocking `file_assets` and `object_types` RESTRICT constraints)
        tx.prepare_cached("DELETE FROM objects WHERE space_id = ?1")?
            .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM object_templates WHERE space_id = ?1")?
            .execute(params![&clean_space])?;

        // 3. Drop GC queue entries for assets in this space, then remove file_assets & blobs
        tx.prepare_cached(
            "DELETE FROM gc_candidates WHERE asset_id IN (SELECT id FROM file_assets WHERE space_id = ?1)",
        )?
        .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM file_assets WHERE space_id = ?1")?
            .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM blobs WHERE space_id = ?1")?
            .execute(params![&clean_space])?;

        // 4. Remove remaining space-scoped records and the space row itself
        tx.prepare_cached("DELETE FROM collections WHERE space_id = ?1")?
            .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM tags WHERE space_id = ?1")?
            .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM saved_queries WHERE space_id = ?1")?
            .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM object_types WHERE space_id = ?1")?
            .execute(params![&clean_space])?;
        tx.prepare_cached("DELETE FROM spaces WHERE id = ?1")?
            .execute(params![&clean_space])?;

        // 5. Reconcile persisted `activeSpaceId` and `workspaceSession` app settings
        let persisted_active: Option<String> = tx
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
            .query_row(params![APP_SETTING_ACTIVE_SPACE_ID], |r| r.get(0))
            .optional()?;
        if persisted_active
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|v| v.as_str().map(|s| s.trim().to_string()))
            .as_deref()
            == Some(clean_space.as_str())
        {
            let encoded = serde_json::to_string(&json!(&next_space_id))?;
            tx.prepare_cached(
                "INSERT INTO app_settings (key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            )?
            .execute(params![APP_SETTING_ACTIVE_SPACE_ID, encoded, &now])?;
        }

        let persisted_session: Option<String> = tx
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = ?1")?
            .query_row(params![APP_SETTING_WORKSPACE_SESSION], |r| r.get(0))
            .optional()?;
        if persisted_session
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|v| {
                v.get("spaceId")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
            })
            .as_deref()
            == Some(clean_space.as_str())
        {
            tx.prepare_cached("DELETE FROM app_settings WHERE key = ?1")?
                .execute(params![APP_SETTING_WORKSPACE_SESSION])?;
        }

        // 6. Record sync tombstones
        for bid in &block_ids {
            record_sync_change_conn(&tx, "block", bid, Some(&clean_space), ChangeOp::Delete, &hlc)?;
        }
        for (_, oid) in &object_rows {
            record_sync_change_conn(
                &tx,
                "object",
                oid,
                Some(&clean_space),
                ChangeOp::Delete,
                &hlc,
            )?;
        }
        for tid in &template_ids {
            record_sync_change_conn(
                &tx,
                "object_template",
                tid,
                Some(&clean_space),
                ChangeOp::Delete,
                &hlc,
            )?;
        }
        for qid in &query_ids {
            record_sync_change_conn(
                &tx,
                "saved_query",
                qid,
                Some(&clean_space),
                ChangeOp::Delete,
                &hlc,
            )?;
        }
        for cid in &collection_ids {
            record_sync_change_conn(
                &tx,
                "collection",
                cid,
                Some(&clean_space),
                ChangeOp::Delete,
                &hlc,
            )?;
        }
        for tag_id in &tag_ids {
            record_sync_change_conn(
                &tx,
                "tag",
                tag_id,
                Some(&clean_space),
                ChangeOp::Delete,
                &hlc,
            )?;
        }
        for ot_id in &type_ids {
            record_sync_change_conn(
                &tx,
                "object_type",
                ot_id,
                Some(&clean_space),
                ChangeOp::Delete,
                &hlc,
            )?;
        }
        for aid in &asset_ids {
            record_sync_change_conn(
                &tx,
                "file_asset",
                aid,
                Some(&clean_space),
                ChangeOp::Delete,
                &hlc,
            )?;
        }
        for bid in &blob_ids {
            record_sync_change_conn(&tx, "blob", bid, None, ChangeOp::Delete, &hlc)?;
        }
        record_sync_change_conn(
            &tx,
            "space",
            &clean_space,
            Some(&clean_space),
            ChangeOp::Delete,
            &hlc,
        )?;
        compact_unpaired_tombstones_conn(&tx, 5000)?;
        tx.commit()?;

        // 7. Reclaim only files that no longer need to be retained.
        let mut reclaimed_blobs = 0usize;
        if let Some(retained) = snapshot_retained_blobs {
            for bid in &blob_ids {
                if !retained.contains(bid)
                    && !active_lease_blobs.contains(bid)
                    && !pending_uploads.contains(bid)
                    && blob_store::remove_gblob_file(&self.vault_dir, bid).is_ok()
                {
                    reclaimed_blobs += 1;
                }
            }
        }

        Ok(DeleteSpaceResult {
            deleted_space_id: clean_space,
            next_space_id,
            removed_objects,
            removed_file_assets,
            reclaimed_blobs,
        })
    }

    pub fn get_bootstrap(
        &self,
        space_id: Option<&str>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<SpaceBootstrap> {
        let spaces = self.list_spaces()?;
        let app_settings = self.get_all_app_settings()?;
        let active_space = if let Some(sid) = space_id {
            spaces
                .iter()
                .find(|s| s.id == sid)
                .cloned()
                .ok_or_else(|| AppError::NotFound("space".into()))?
        } else if let Some(persisted_sid) = resolve_persisted_active_space_id(&app_settings, &spaces)
        {
            spaces
                .iter()
                .find(|s| s.id == persisted_sid)
                .cloned()
                .ok_or_else(|| AppError::NotFound("space".into()))?
        } else {
            spaces
                .first()
                .cloned()
                .ok_or_else(|| AppError::NotFound("space".into()))?
        };

        let sid = &active_space.id;
        let object_types = self.list_object_types(sid)?;
        let tags = self.list_tags(sid)?;
        let collections = self.list_collections(sid)?;
        let templates = self.list_template_summaries(sid)?;
        let pinned_objects = self.list_objects(
            ListObjectsFilter {
                space_id: sid.clone(),
                type_id: None,
                tag_id: None,
                collection_id: None,
                search: None,
                pinned_only: Some(true),
                confidential_only: None,
                include_deleted: Some(false),
                sort_by: Some("updated_at".into()),
                sort_dir: Some("desc".into()),
                limit: Some(50),
                offset: None,
            },
            dek,
        )?;
        let recent_objects = self.list_objects(
            ListObjectsFilter {
                space_id: sid.clone(),
                type_id: None,
                tag_id: None,
                collection_id: None,
                search: None,
                pinned_only: None,
                confidential_only: None,
                include_deleted: Some(false),
                sort_by: Some("updated_at".into()),
                sort_dir: Some("desc".into()),
                limit: Some(12),
                offset: None,
            },
            dek,
        )?;
        let saved_queries = self.list_saved_queries(sid)?;
        let trash_count: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM objects WHERE space_id = ?1 AND deleted_at IS NOT NULL",
            )?
            .query_row(params![sid], |r| r.get(0))?;

        Ok(SpaceBootstrap {
            spaces,
            active_space,
            object_types,
            tags,
            collections,
            templates,
            pinned_objects,
            recent_objects,
            saved_queries,
            trash_count,
            app_settings,
        })
    }

    // ---------- Encrypted App Settings (stored inside vault.db) ----------

    pub fn get_all_app_settings(&self) -> AppResult<HashMap<String, Value>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT key, value_json FROM app_settings WHERE key NOT LIKE 'sync.%'")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = HashMap::new();
        for r in rows {
            let (k, raw) = r?;
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                out.insert(k, v);
            }
        }
        Ok(out)
    }

    pub fn set_app_setting(&self, key: &str, value: Value) -> AppResult<()> {
        let clean_key = security::validate_non_empty(key, 64, "setting key")?;
        if clean_key.starts_with("sync.") {
            return Err(AppError::Validation(
                "Internal sync.* namespace cannot be modified via generic settings".into(),
            ));
        }
        if !clean_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        {
            return Err(AppError::Validation("Invalid setting key characters".into()));
        }
        let encoded = serde_json::to_string(&value)?;
        if encoded.len() > 256 * 1024 {
            return Err(AppError::Validation("Setting value exceeds size limit".into()));
        }
        let now = now_iso();
        self.conn.prepare_cached(
            "INSERT INTO app_settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        )?
        .execute(params![clean_key, encoded, now])?;
        Ok(())
    }

    // ---------- Object Types ----------

    pub fn list_object_types(&self, space_id: &str) -> AppResult<Vec<ObjectType>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT ot.id, ot.space_id, ot.slug, ot.name, ot.plural_name, ot.description,
                    ot.icon, ot.color, ot.layout, ot.is_builtin, ot.sort_order,
                    ot.properties_schema, ot.ui_config_json, ot.default_template_id,
                    COALESCE(oc.cnt, 0) AS cnt, ot.created_at
             FROM object_types ot
             LEFT JOIN (
                 SELECT type_id, COUNT(*) AS cnt
                 FROM objects
                 WHERE space_id = ?1 AND deleted_at IS NULL
                 GROUP BY type_id
             ) oc ON oc.type_id = ot.id
             WHERE ot.space_id = ?1
             ORDER BY ot.sort_order ASC, ot.name ASC",
        )?;
        let rows = stmt.query_map(params![space_id], map_object_type_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn update_object_type_ui_config(&self, type_id: &str, ui_config: Value) -> AppResult<()> {
        if !ui_config.is_object() {
            return Err(AppError::Validation("uiConfig must be a JSON object".into()));
        }
        let ui_json = serde_json::to_string(&ui_config)?;
        if ui_json.len() > 16 * 1024 {
            return Err(AppError::Validation("uiConfig exceeds size limit".into()));
        }
        let now = now_iso();
        let changed = self.conn.prepare_cached(
            "UPDATE object_types SET ui_config_json = ?1, updated_at = ?2 WHERE id = ?3",
        )?
        .execute(params![ui_json, now, type_id])?;
        if changed == 0 {
            return Err(AppError::NotFound("object type".into()));
        }
        Ok(())
    }

    pub fn update_object_type_layout(&self, type_id: &str, layout: &str) -> AppResult<()> {
        let valid = security::validate_layout(layout)?;
        let now = now_iso();
        let changed = self.conn.prepare_cached(
            "UPDATE object_types SET layout = ?1, updated_at = ?2 WHERE id = ?3",
        )?
        .execute(params![valid, now, type_id])?;
        if changed == 0 {
            return Err(AppError::NotFound("object type".into()));
        }
        Ok(())
    }

    pub fn upsert_object_type(&self, input: UpsertObjectTypeInput) -> AppResult<ObjectType> {
        let name = security::validate_non_empty(&input.name, 60, "object type name")?;
        let plural = security::validate_non_empty(&input.plural_name, 60, "plural name")?;
        let color = security::validate_color(&input.color)?;
        let layout = security::validate_layout(&input.layout)?;
        let icon = security::validate_non_empty(&input.icon, 40, "icon")?;
        security::validate_text_len(&input.description, 400, "description")?;
        let schema_json = serde_json::to_string(&input.properties_schema)?;
        let ui_config_json = match input.ui_config {
            Some(ref v) if v.is_object() => Some(serde_json::to_string(v)?),
            _ => None,
        };
        let now = now_iso();

        let id = if let Some(existing_id) = input.id {
            let cur_default_tpl: Option<String> = self
                .conn
                .prepare_cached(
                    "SELECT default_template_id FROM object_types WHERE id = ?1 AND space_id = ?2",
                )?
                .query_row(params![&existing_id, &input.space_id], |r| r.get(0))
                .map_err(|_| AppError::NotFound("object type".into()))?;

            let next_default_tpl = match input.default_template_id {
                Some(Some(ref tid)) if !tid.trim().is_empty() => {
                    let valid: bool = self
                        .conn
                        .prepare_cached(
                            "SELECT EXISTS(SELECT 1 FROM object_templates WHERE id = ?1 AND space_id = ?2 AND type_id = ?3)",
                        )?
                        .query_row(params![tid.trim(), &input.space_id, &existing_id], |r| {
                            Ok(r.get::<_, i64>(0)? != 0)
                        })?;
                    if !valid {
                        return Err(AppError::Validation(
                            "指定されたデフォルトテンプレートはこの Object Type に存在しません。".into(),
                        ));
                    }
                    Some(tid.trim().to_string())
                }
                Some(_) => None,
                None => cur_default_tpl,
            };

            let changed = if let Some(ref ui_json) = ui_config_json {
                self.conn.execute(
                    "UPDATE object_types
                     SET name = ?1, plural_name = ?2, description = ?3, icon = ?4, color = ?5,
                         layout = ?6, properties_schema = ?7, ui_config_json = ?8,
                         default_template_id = ?9, updated_at = ?10
                     WHERE id = ?11 AND space_id = ?12",
                    params![
                        name,
                        plural,
                        input.description.trim(),
                        icon,
                        color,
                        layout,
                        schema_json,
                        ui_json,
                        &next_default_tpl,
                        now,
                        existing_id,
                        input.space_id
                    ],
                )?
            } else {
                self.conn.execute(
                    "UPDATE object_types
                     SET name = ?1, plural_name = ?2, description = ?3, icon = ?4, color = ?5,
                         layout = ?6, properties_schema = ?7, default_template_id = ?8, updated_at = ?9
                     WHERE id = ?10 AND space_id = ?11",
                    params![
                        name,
                        plural,
                        input.description.trim(),
                        icon,
                        color,
                        layout,
                        schema_json,
                        &next_default_tpl,
                        now,
                        existing_id,
                        input.space_id
                    ],
                )?
            };
            if changed == 0 {
                return Err(AppError::NotFound("object type".into()));
            }
            existing_id
        } else {
            let new_type_id = new_id();
            let slug = format!(
                "{}_{}",
                slugify(&name),
                &new_type_id[new_type_id.len().saturating_sub(6)..]
            );
            let max_order: i64 = self.conn.query_row(
                "SELECT COALESCE(MAX(sort_order), 10) FROM object_types WHERE space_id = ?1",
                params![input.space_id],
                |r| r.get(0),
            )?;
            self.conn.execute(
                "INSERT INTO object_types
                 (id, space_id, slug, name, plural_name, description, icon, color, layout, is_builtin, sort_order, properties_schema, ui_config_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11, ?12, ?13, ?14)",
                params![
                    new_type_id,
                    input.space_id,
                    slug,
                    name,
                    plural,
                    input.description.trim(),
                    icon,
                    color,
                    layout,
                    max_order + 1,
                    schema_json,
                    ui_config_json.as_deref().unwrap_or("{}"),
                    now,
                    now
                ],
            )?;
            new_type_id
        };

        let mut stmt = self.conn.prepare_cached(
            "SELECT ot.id, ot.space_id, ot.slug, ot.name, ot.plural_name, ot.description,
                    ot.icon, ot.color, ot.layout, ot.is_builtin, ot.sort_order,
                    ot.properties_schema, ot.ui_config_json, ot.default_template_id,
                    (SELECT COUNT(*) FROM objects o WHERE o.space_id = ot.space_id AND o.type_id = ot.id AND o.deleted_at IS NULL) AS cnt,
                    ot.created_at
             FROM object_types ot
             WHERE ot.id = ?1 AND ot.space_id = ?2",
        )?;
        Ok(stmt.query_row(params![id, input.space_id], map_object_type_row)?)
    }

    pub fn delete_object_type(&mut self, space_id: &str, type_id: &str) -> AppResult<()> {
        let (slug, is_builtin): (String, i64) = self
            .conn
            .query_row(
                "SELECT slug, is_builtin FROM object_types WHERE id = ?1 AND space_id = ?2",
                params![type_id, space_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| AppError::NotFound("object type".into()))?;

        if is_builtin != 0
            || matches!(
                slug.as_str(),
                "daily_note" | "page" | "weblink" | "file" | "task"
            )
        {
            return Err(AppError::Validation(
                "基本 Object Type（Daily Note / Page / Weblink / File / Task）は削除できません。".into(),
            ));
        }

        // Reassign any existing objects of this type to Page (or soft-delete if Page missing) so no data is lost silently
        let fallback_page_id: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM object_types WHERE space_id = ?1 AND slug = 'page' LIMIT 1",
                params![space_id],
                |r| r.get(0),
            )
            .ok();

        let tx = self.conn.transaction()?;
        if let Some(pid) = fallback_page_id {
            tx.execute(
                "UPDATE objects SET type_id = ?1, updated_at = ?2 WHERE type_id = ?3 AND space_id = ?4",
                params![pid, now_iso(), type_id, space_id],
            )?;
        } else {
            let doomed_ids: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT id FROM objects WHERE type_id = ?1 AND space_id = ?2",
                )?;
                stmt.query_map(params![type_id, space_id], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            for oid in &doomed_ids {
                delete_object_fts_conn(&tx, oid)?;
            }
            tx.execute(
                "DELETE FROM objects WHERE type_id = ?1 AND space_id = ?2",
                params![type_id, space_id],
            )?;
        }
        tx.execute(
            "UPDATE collections SET type_id = NULL WHERE type_id = ?1 AND space_id = ?2",
            params![type_id, space_id],
        )?;
        tx.execute(
            "DELETE FROM object_types WHERE id = ?1 AND space_id = ?2",
            params![type_id, space_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn reorder_object_types(
        &mut self,
        space_id: &str,
        ordered_type_ids: &[String],
    ) -> AppResult<Vec<ObjectType>> {
        let clean_space = security::validate_non_empty(space_id, 80, "spaceId")?;
        if ordered_type_ids.is_empty() {
            return Err(AppError::Validation(
                "orderedTypeIds must not be empty".into(),
            ));
        }

        let existing = self.list_object_types(&clean_space)?;
        if existing.is_empty() {
            return Err(AppError::NotFound("space".into()));
        }

        let existing_order: HashMap<&str, i64> = existing
            .iter()
            .map(|ot| (ot.id.as_str(), ot.sort_order))
            .collect();

        let mut seen: HashSet<&str> = HashSet::with_capacity(ordered_type_ids.len());
        let mut final_ids: Vec<String> = Vec::with_capacity(existing.len());

        for raw_id in ordered_type_ids {
            let tid = raw_id.trim();
            if tid.is_empty() {
                return Err(AppError::Validation(
                    "orderedTypeIds contains an empty ID".into(),
                ));
            }
            if !existing_order.contains_key(tid) {
                return Err(AppError::Validation(
                    "orderedTypeIds contains an unknown or out-of-space object type".into(),
                ));
            }
            if !seen.insert(tid) {
                return Err(AppError::Validation(
                    "orderedTypeIds contains duplicate IDs".into(),
                ));
            }
            final_ids.push(tid.to_string());
        }

        // Preserve any concurrently added object types in this space at the end in their existing order.
        for ot in &existing {
            if !seen.contains(ot.id.as_str()) {
                final_ids.push(ot.id.clone());
            }
        }

        let now = now_iso();
        let mut changed_entries: Vec<(&str, i64)> = Vec::new();
        for (idx, tid) in final_ids.iter().enumerate() {
            let next_order = idx as i64;
            if existing_order.get(tid.as_str()).copied() != Some(next_order) {
                changed_entries.push((tid.as_str(), next_order));
            }
        }

        if !changed_entries.is_empty() {
            let tx = self.conn.transaction()?;
            for (tid, next_order) in changed_entries {
                let hlc = self.hlc.tick();
                tx.prepare_cached(
                    "UPDATE object_types SET sort_order = ?1, hlc = ?2, updated_at = ?3
                     WHERE id = ?4 AND space_id = ?5",
                )?
                .execute(params![next_order, &hlc, &now, tid, &clean_space])?;
                record_sync_change_conn(
                    &tx,
                    "object_type",
                    tid,
                    Some(&clean_space),
                    ChangeOp::Upsert,
                    &hlc,
                )?;
            }
            tx.commit()?;
        }

        self.list_object_types(&clean_space)
    }
}
