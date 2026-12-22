use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::security;
use crate::sync_primitives::{
    compact_unpaired_tombstones_conn, record_sync_change_conn, ChangeOp,
};

use super::helpers::{
    BlockText, ObjectText, decrypt_field_if_encrypted, decrypt_field_or_placeholder,
    encrypt_field_if_conf, extract_property_links, finalize_object_summary, iso_to_local_ymd,
    load_blocks_conn, local_today_ymd, map_raw_object_summary, new_id, normalize_iso_timestamp,
    insert_object_links_conn, now_iso, prepare_blocks_payload, strip_inline_markdown, sync_object_links_conn,
    truncate_snippet,
};
use super::media::{
    extract_object_asset_slots, sync_object_asset_refs_conn, sync_revision_asset_refs_conn,
    PreparedBlockRef,
};
use super::search::{
    confidential_match, delete_object_fts_conn, load_object_text_conn, normalize_search_text, rebuild_object_fts_conn,
    search_tokens, unigram_query, write_object_fts_conn,
};
use super::Database;

pub(super) fn remap_props_assets(props: &mut Value, remap: &HashMap<String, String>) {
    if remap.is_empty() {
        return;
    }
    if let Some(map) = props.as_object_mut() {
        for key in ["primaryAssetId", "faviconAssetId", "assetId", "mediaId"] {
            if let Some(cur) = map.get(key).and_then(|v| v.as_str()).map(String::from)
                && let Some(next_id) = remap.get(&cur)
            {
                map.insert(key.to_string(), Value::String(next_id.clone()));
            }
        }
    }
}

pub(super) fn collect_props_asset_ids(props: &Value, out: &mut HashSet<String>) {
    if let Some(map) = props.as_object() {
        for key in ["primaryAssetId", "faviconAssetId", "assetId", "mediaId"] {
            if let Some(id) = map
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.insert(id.to_string());
            }
        }
    }
}

/// Mask confidential standalone `File` titles in list/recent/pinned summaries per Spec §3,
/// revealing the decrypted filename-derived title only inside `get_object_detail`.
fn mask_confidential_file_in_list(summary: &mut ObjectSummary) {
    if summary.is_confidential && summary.type_slug == "file" {
        summary.title = "機密ファイル".to_string();
        summary.subtitle.clear();
    }
}

/// Metadata updates do not change block references. Avoid loading and reserializing
/// the whole document, including confidential blocks, for a pin or cover change.
fn update_metadata_assets(
    conn: &rusqlite::Connection,
    existing: &ObjectSummary,
    cover_id: Option<&str>,
    properties: &Value,
    hlc: &str,
) -> AppResult<()> {
    let mut desired = extract_object_asset_slots(cover_id, properties, &[]);
    if desired
        == extract_object_asset_slots(
            existing.cover_media_id.as_deref(),
            &existing.properties,
            &[],
        )
    {
        return Ok(());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT slot_key, asset_id FROM object_asset_refs
         WHERE object_id = ?1 AND slot_key GLOB 'block:*'",
    )?;
    let blocks = stmt.query_map([&existing.id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    for slot in blocks {
        desired.push(slot?);
    }
    sync_object_asset_refs_conn(
        conn,
        &existing.space_id,
        &existing.id,
        existing.is_confidential,
        &desired,
        hlc,
    )
}

fn compute_object_canonical_url(
    type_slug: &str,
    is_confidential: bool,
    props_val: &Value,
) -> Option<String> {
    if is_confidential || type_slug != "weblink" {
        return None;
    }
    props_val
        .get("url")
        .and_then(|v| v.as_str())
        .and_then(crate::weblink::canonical_compare_url)
}

impl Database {
    // ---------- Objects ----------

    pub fn create_object(
        &mut self,
        input: CreateObjectInput,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        self.create_object_with_confidential(input, false, dek)
    }

    pub fn create_object_with_options(
        &mut self,
        input: CreateObjectInput,
        is_confidential: bool,
        skip_default_template: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        self.create_object_with_initial_state(
            input,
            is_confidential,
            skip_default_template,
            false,
            false,
            dek,
        )
    }

    pub fn create_object_with_initial_state(
        &mut self,
        input: CreateObjectInput,
        is_confidential: bool,
        skip_default_template: bool,
        initial_wide_mode: bool,
        initial_pinned: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let id = self.create_object_id_with_timestamps_and_pin(
            None,
            input,
            skip_default_template,
            is_confidential,
            initial_wide_mode,
            initial_pinned,
            dek,
            None,
            None,
        )?;
        self.get_object_detail(&id, dek)
    }

    /// Lightweight object creation returning only the generated ID (skips `get_object_detail` readback).
    /// Uses a savepoint so callers (e.g., bulk imports & workspace seed) can batch inside an outer transaction.
    pub fn create_object_id_with_confidential(
        &mut self,
        input: CreateObjectInput,
        is_confidential: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<String> {
        self.create_object_id_with_options(input, is_confidential, false, false, dek)
    }

    pub(super) fn create_object_id_with_options(
        &mut self,
        input: CreateObjectInput,
        is_confidential: bool,
        skip_default_template: bool,
        initial_wide_mode: bool,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<String> {
        self.create_object_id_with_timestamps(
            None,
            input,
            skip_default_template,
            is_confidential,
            initial_wide_mode,
            dek,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_object_id_with_timestamps(
        &mut self,
        override_id: Option<String>,
        input: CreateObjectInput,
        skip_default_template: bool,
        is_confidential: bool,
        initial_wide_mode: bool,
        dek: Option<&[u8; 32]>,
        created_at_override: Option<&str>,
        updated_at_override: Option<&str>,
    ) -> AppResult<String> {
        self.create_object_id_with_timestamps_and_pin(
            override_id,
            input,
            skip_default_template,
            is_confidential,
            initial_wide_mode,
            false,
            dek,
            created_at_override,
            updated_at_override,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_object_id_with_timestamps_and_pin(
        &mut self,
        override_id: Option<String>,
        mut input: CreateObjectInput,
        skip_default_template: bool,
        is_confidential: bool,
        mut initial_wide_mode: bool,
        initial_pinned: bool,
        dek: Option<&[u8; 32]>,
        created_at_override: Option<&str>,
        updated_at_override: Option<&str>,
    ) -> AppResult<String> {
        // Auto-apply the Object Type's Default Template when creating a fresh blank object
        // (`initial_blocks == None && properties == None && daily_date == None && !skip_default_template`).
        if !skip_default_template
            && input.initial_blocks.is_none()
            && input.properties.is_none()
            && input.daily_date.is_none()
            && let Some(default_tid) = self.resolve_effective_default_template_id(
                &input.space_id,
                &input.type_id,
                None,
            )?
            && let Ok(tpl) = self.get_template(&default_tid)
        {
            let lang = self.active_language_code();
            let ctx = super::templates::TemplateVarContext::for_today(lang);

            let input_is_untitled = {
                let t = input.title.trim();
                t.is_empty() || t.eq_ignore_ascii_case("untitled") || t == "無題"
            };
            if input_is_untitled && !tpl.default_title.trim().is_empty() {
                input.title =
                    super::templates::resolve_template_variables(tpl.default_title.trim(), &ctx);
            } else if input.title.contains('{') {
                input.title = super::templates::resolve_template_variables(&input.title, &ctx);
            }
            if input.subtitle.as_deref().unwrap_or("").is_empty() && !tpl.subtitle.is_empty() {
                input.subtitle = Some(super::templates::resolve_template_variables(
                    &tpl.subtitle,
                    &ctx,
                ));
            }
            if input.icon.is_none() && !tpl.icon.trim().is_empty() {
                input.icon = Some(tpl.icon);
            }
            if input.cover_color.is_none() && tpl.cover_color.is_some() {
                input.cover_color = tpl.cover_color;
            }
            let mut tpl_cover_media = tpl.cover_media_id;
            let mut tpl_props = super::templates::resolve_template_properties(&tpl.properties, &ctx);
            let mut tpl_blocks = super::templates::resolve_template_blocks(&tpl.blocks, &ctx);
            if is_confidential {
                if dek.is_none() {
                    return Err(AppError::VaultLocked);
                }
                self.remap_template_assets_for_confidential(
                    &input.space_id,
                    &mut tpl_cover_media,
                    &mut tpl_props,
                    &mut tpl_blocks,
                )?;
            }
            if input.cover_media_id.is_none() && tpl_cover_media.is_some() {
                input.cover_media_id = tpl_cover_media;
            }
            initial_wide_mode = tpl.wide_mode;
            input.properties = Some(tpl_props);
            if input.tag_ids.is_none() {
                input.tag_ids = Some(self.filter_existing_tag_ids(&input.space_id, &tpl.tag_ids)?);
            }
            if input.collection_ids.is_none() {
                input.collection_ids =
                    Some(self.filter_existing_collection_ids(&input.space_id, &tpl.collection_ids)?);
            }
            if !tpl_blocks.is_empty() {
                input.initial_blocks = Some(tpl_blocks);
            }
        }

        let title = if input.title.trim().is_empty() {
            "Untitled".to_string()
        } else {
            security::validate_text_len(&input.title, 240, "title")?;
            input.title.trim().to_string()
        };
        let subtitle = input.subtitle.unwrap_or_default();
        security::validate_text_len(&subtitle, 500, "subtitle")?;

        let (type_color, type_slug): (String, String) = self
            .conn
            .prepare_cached("SELECT color, slug FROM object_types WHERE id = ?1 AND space_id = ?2")?
            .query_row(params![input.type_id, input.space_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;

        if let Some(ref d) = input.daily_date {
            security::validate_date_yyyy_mm_dd(d)?;
        }
        let cover_color = match input.cover_color {
            Some(c) if !c.trim().is_empty() => Some(security::validate_color(&c)?),
            _ => Some(type_color),
        };
        let props_val = input.properties.unwrap_or_else(|| json!({}));
        let canonical_url = compute_object_canonical_url(&type_slug, is_confidential, &props_val);
        let props_str = serde_json::to_string(&props_val)?;
        if is_confidential && dek.is_none() {
            return Err(AppError::VaultLocked);
        }

        let id = match override_id {
            Some(oid) if !oid.trim().is_empty() => oid,
            _ => {
                if let Some(ref d) = input.daily_date {
                    let cand =
                        crate::sync_primitives::deterministic_daily_note_id(&input.space_id, d);
                    let exists: bool = self
                        .conn
                        .prepare_cached("SELECT EXISTS(SELECT 1 FROM objects WHERE id = ?1)")?
                        .query_row(params![&cand], |r| Ok(r.get::<_, i64>(0)? != 0))?;
                    if exists { new_id() } else { cand }
                } else {
                    new_id()
                }
            }
        };
        let now = now_iso();
        let effective_created = created_at_override
            .and_then(normalize_iso_timestamp)
            .unwrap_or_else(|| now.clone());
        let effective_updated = updated_at_override
            .and_then(normalize_iso_timestamp)
            .unwrap_or_else(|| effective_created.clone());
        let hlc = self.hlc.tick();
        let created_day = iso_to_local_ymd(&effective_created).unwrap_or_else(local_today_ymd);

        let mut prop_hlcs = BTreeMap::new();
        if let Some(map) = props_val.as_object() {
            for k in map.keys() {
                prop_hlcs.insert(k.clone(), hlc.clone());
            }
        }
        let prop_hlcs_str = serde_json::to_string(&prop_hlcs)?;

        let initial_blocks = input.initial_blocks.unwrap_or_else(|| {
            vec![BlockInput {
                id: None,
                sort_key: None,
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
            let stored_content = encrypt_field_if_conf(
                is_confidential,
                dek,
                &id,
                "block_content",
                &b.plain_content,
            )?;
            let stored_b_props =
                encrypt_field_if_conf(is_confidential, dek, &id, "block_props", &b.plain_props)?;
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

        let sp = self.conn.savepoint()?;
        sp.prepare_cached(
            "INSERT INTO objects
             (id, space_id, type_id, title, subtitle, icon, cover_color, cover_media_id, wide_mode, daily_date,
              canonical_url, properties_json, prop_hlcs_json, excerpt, pinned, is_confidential, word_count, revision, hlc, created_day, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, 1, ?18, ?19, ?20, ?21)",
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
            if initial_wide_mode { 1 } else { 0 },
            input.daily_date,
            canonical_url,
            stored_props,
            prop_hlcs_str,
            prepared.excerpt,
            if initial_pinned { 1 } else { 0 },
            if is_confidential { 1 } else { 0 },
            prepared.word_count,
            &hlc,
            created_day,
            effective_created,
            effective_updated
        ])?;

        if let Some(tag_ids) = input.tag_ids {
            let mut stmt = sp.prepare_cached(
                "INSERT OR IGNORE INTO object_tags (object_id, tag_id, hlc) VALUES (?1, ?2, ?3)",
            )?;
            for tid in tag_ids {
                if stmt.execute(params![&id, &tid, &hlc])? > 0 {
                    record_sync_change_conn(
                        &sp,
                        "object_tag",
                        &format!("{id}:{tid}"),
                        Some(&input.space_id),
                        ChangeOp::Upsert,
                        &hlc,
                    )?;
                }
            }
        }
        if let Some(col_ids) = input.collection_ids {
            let mut stmt = sp.prepare_cached(
                "INSERT OR IGNORE INTO collection_objects (collection_id, object_id, position, hlc) VALUES (?1, ?2, 0, ?3)",
            )?;
            for cid in col_ids {
                if stmt.execute(params![&cid, &id, &hlc])? > 0 {
                    record_sync_change_conn(
                        &sp,
                        "collection_object",
                        &format!("{cid}:{id}"),
                        Some(&input.space_id),
                        ChangeOp::Upsert,
                        &hlc,
                    )?;
                }
            }
        }
        {
            let mut stmt = sp.prepare_cached(
                "INSERT INTO blocks (id, object_id, position, sort_key, block_type, content, props_json, hlc, placement_hlc, content_hlc, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?8, ?9, ?10)",
            )?;
            for (bid, pos, skey, btype, content, props_str, _) in &stored_blocks {
                stmt.execute(params![
                    bid,
                    id,
                    pos,
                    skey,
                    btype,
                    content,
                    props_str,
                    &hlc,
                    effective_created,
                    effective_updated
                ])?;
                record_sync_change_conn(
                    &sp,
                    "block",
                    bid,
                    Some(&input.space_id),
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
        let desired_slots =
            extract_object_asset_slots(input.cover_media_id.as_deref(), &props_val, &block_refs);
        sync_object_asset_refs_conn(
            &sp,
            &input.space_id,
            &id,
            is_confidential,
            &desired_slots,
            &hlc,
        )?;

        let mut all_links = prepared.extracted_links;
        let link_ctx = if !prepared.fts_body.trim().is_empty() {
            prepared.fts_body.as_str()
        } else {
            title.as_str()
        };
        all_links.extend(extract_property_links(
            &id,
            is_confidential,
            dek,
            &props_val,
            link_ctx,
        )?);
        sync_object_links_conn(&sp, &input.space_id, &id, all_links, &now)?;
        write_object_fts_conn(
            &sp,
            &id,
            &input.space_id,
            &title,
            &subtitle,
            &prepared.fts_body,
            is_confidential,
        )?;
        record_sync_change_conn(
            &sp,
            "object",
            &id,
            Some(&input.space_id),
            ChangeOp::Upsert,
            &hlc,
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
        let hlc = self.hlc.tick();
        let existing = self.get_object_summary_unmasked(&input.id, dek)?;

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

        let raw_phlcs: String = self
            .conn
            .prepare_cached("SELECT prop_hlcs_json FROM objects WHERE id = ?1")?
            .query_row(params![&input.id], |r| r.get(0))
            .unwrap_or_else(|_| "{}".into());
        let mut prop_hlcs: BTreeMap<String, String> =
            serde_json::from_str(&raw_phlcs).unwrap_or_default();

        let (type_id, effective_type_slug) = match input.type_id {
            Some(ref tid) if tid != &existing.type_id => {
                let slug: String = self
                    .conn
                    .prepare_cached(
                        "SELECT slug FROM object_types WHERE id = ?1 AND space_id = ?2",
                    )?
                    .query_row(params![tid, existing.space_id], |r| r.get(0))
                    .optional()?
                    .ok_or_else(|| AppError::NotFound("target object type".into()))?;
                (tid.clone(), slug)
            }
            _ => (existing.type_id.clone(), existing.type_slug.clone()),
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
        let wide_mode = input.wide_mode.unwrap_or(existing.wide_mode);
        let pinned = input.pinned.unwrap_or(existing.pinned);

        let next_props_val = match input.properties {
            Some(v) => {
                // Update per-key HLC ONLY for keys whose value changed or were deleted!
                let old_obj = existing.properties.as_object();
                let new_obj = v.as_object();
                if let Some(nm) = new_obj {
                    for (k, nv) in nm {
                        let changed = old_obj.and_then(|om| om.get(k)) != Some(nv);
                        if changed {
                            prop_hlcs.insert(k.clone(), hlc.clone());
                        }
                    }
                }
                if let Some(om) = old_obj {
                    for k in om.keys() {
                        if new_obj.and_then(|nm| nm.get(k)).is_none() {
                            prop_hlcs.insert(k.clone(), hlc.clone());
                        }
                    }
                }
                v
            }
            None => existing.properties.clone(),
        };
        let canonical_url = compute_object_canonical_url(
            &effective_type_slug,
            existing.is_confidential,
            &next_props_val,
        );
        let properties_plain = serde_json::to_string(&next_props_val)?;
        let prop_hlcs_str = serde_json::to_string(&prop_hlcs)?;

        let fts_needs_rebuild =
            !existing.is_confidential && (title != existing.title || subtitle != existing.subtitle);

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
        update_metadata_assets(
            &tx,
            &existing,
            cover_media_id.as_deref(),
            &next_props_val,
            &hlc,
        )?;
        tx.prepare_cached(
            "UPDATE objects
             SET type_id = ?1, title = ?2, subtitle = ?3, icon = ?4, cover_color = ?5, cover_media_id = ?6,
                 wide_mode = ?7, canonical_url = ?8, properties_json = ?9, prop_hlcs_json = ?10, pinned = ?11,
                 revision = revision + 1, hlc = ?12, updated_at = ?13
             WHERE id = ?14",
        )?
        .execute(params![
            type_id,
            stored_title,
            stored_subtitle,
            icon,
            cover_color,
            cover_media_id,
            if wide_mode { 1 } else { 0 },
            canonical_url,
            stored_props,
            prop_hlcs_str,
            if pinned { 1 } else { 0 },
            &hlc,
            now,
            input.id
        ])?;

        if ["sourceObjectId", "relatedObjectIds"]
            .iter()
            .any(|&key| existing.properties.get(key) != next_props_val.get(key))
        {
            // Preserve block links and their IDs when only a property link changes.
            let text = load_object_text_conn(&tx, &input.id, dek)?;
            let context = if text.fts_body.is_empty() {
                &title
            } else {
                &text.fts_body
            };
            let links = extract_property_links(
                &input.id,
                existing.is_confidential,
                dek,
                &next_props_val,
                context,
            )?;
            tx.prepare_cached(
                "DELETE FROM object_links WHERE source_object_id = ?1 AND source_block_id IS NULL",
            )?
            .execute([&input.id])?;
            insert_object_links_conn(&tx, &existing.space_id, &input.id, &links, &now)?;
        }
        // Pair-level differential update for `object_tags` (no full delete-and-reinsert churn!)
        if let Some(tag_ids) = input.tag_ids {
            let old_set: HashSet<&str> = existing.tag_ids.iter().map(String::as_str).collect();
            let new_set: HashSet<&str> = tag_ids.iter().map(String::as_str).collect();
            let mut del_stmt = tx.prepare_cached(
                "DELETE FROM object_tags WHERE object_id = ?1 AND tag_id = ?2",
            )?;
            for old_t in &old_set {
                if !new_set.contains(old_t) {
                    del_stmt.execute(params![&input.id, old_t])?;
                    record_sync_change_conn(
                        &tx,
                        "object_tag",
                        &format!("{}:{old_t}", input.id),
                        Some(&existing.space_id),
                        ChangeOp::Delete,
                        &hlc,
                    )?;
                }
            }
            let mut ins_stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO object_tags (object_id, tag_id, hlc) VALUES (?1, ?2, ?3)",
            )?;
            for new_t in &new_set {
                if !old_set.contains(new_t) && ins_stmt.execute(params![&input.id, new_t, &hlc])? > 0
                {
                    record_sync_change_conn(
                        &tx,
                        "object_tag",
                        &format!("{}:{new_t}", input.id),
                        Some(&existing.space_id),
                        ChangeOp::Upsert,
                        &hlc,
                    )?;
                }
            }
        }

        // Pair-level differential update for `collection_objects`
        if let Some(col_ids) = input.collection_ids {
            let old_set: HashSet<&str> =
                existing.collection_ids.iter().map(String::as_str).collect();
            let new_set: HashSet<&str> = col_ids.iter().map(String::as_str).collect();
            let mut del_stmt = tx.prepare_cached(
                "DELETE FROM collection_objects WHERE collection_id = ?1 AND object_id = ?2",
            )?;
            for old_c in &old_set {
                if !new_set.contains(old_c) {
                    del_stmt.execute(params![old_c, &input.id])?;
                    record_sync_change_conn(
                        &tx,
                        "collection_object",
                        &format!("{old_c}:{}", input.id),
                        Some(&existing.space_id),
                        ChangeOp::Delete,
                        &hlc,
                    )?;
                }
            }
            let mut ins_stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO collection_objects (collection_id, object_id, position, hlc) VALUES (?1, ?2, 0, ?3)",
            )?;
            for new_c in &new_set {
                if !old_set.contains(new_c) && ins_stmt.execute(params![new_c, &input.id, &hlc])? > 0
                {
                    record_sync_change_conn(
                        &tx,
                        "collection_object",
                        &format!("{new_c}:{}", input.id),
                        Some(&existing.space_id),
                        ChangeOp::Upsert,
                        &hlc,
                    )?;
                }
            }
        }

        if fts_needs_rebuild {
            rebuild_object_fts_conn(&tx, &input.id, dek)?;
        }
        record_sync_change_conn(
            &tx,
            "object",
            &input.id,
            Some(&existing.space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        tx.commit()?;

        self.get_object_detail(&input.id, dek)
    }

    /// Collect non-deleted Weblink objects in `space_id` (optionally restricted to `only_object_ids`)
    /// that have a valid HTTP(S) URL and are missing title, description, cover thumbnail, favicon, or source.
    pub fn collect_weblink_enrichment_targets(
        &self,
        space_id: &str,
        only_object_ids: Option<&[String]>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<crate::weblink::WeblinkEnrichTarget>> {
        let candidate_ids: Vec<String> = if let Some(ids) = only_object_ids {
            let mut seen = HashSet::with_capacity(ids.len());
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if !id.is_empty() && seen.insert(id.clone()) {
                    out.push(id.clone());
                }
            }
            out
        } else {
            let mut stmt = self.conn.prepare_cached(
                "SELECT o.id
                 FROM objects o
                 JOIN object_types ot ON ot.id = o.type_id
                 WHERE o.space_id = ?1 AND o.deleted_at IS NULL AND ot.slug = 'weblink'
                 ORDER BY o.created_at DESC",
            )?;
            let rows = stmt.query_map(params![space_id], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            out
        };

        let mut targets = Vec::new();
        for oid in candidate_ids {
            let Ok(summary) = self.get_object_summary_unmasked(&oid, dek) else {
                continue;
            };
            if summary.is_deleted
                || summary.space_id != space_id
                || summary.type_slug != "weblink"
            {
                continue;
            }
            let Some(raw_url) = summary
                .properties
                .get("url")
                .and_then(|v| v.as_str())
                .and_then(crate::weblink::extract_raw_http_url)
            else {
                continue;
            };
            let needs = crate::weblink::assess_weblink_enrich_needs(
                &summary.title,
                &summary.subtitle,
                summary.cover_media_id.as_deref(),
                &summary.properties,
                &raw_url,
            );
            if !needs.any() {
                continue;
            }
            targets.push(crate::weblink::WeblinkEnrichTarget {
                object_id: summary.id,
                space_id: summary.space_id,
                is_confidential: summary.is_confidential,
                url: raw_url,
                needs,
            });
        }
        Ok(targets)
    }

    /// Merge auto-fetched webpage metadata (title, description, sanitized cover thumbnail, favicon,
    /// site name, author) into an existing Weblink object without overwriting user edits or
    /// disturbing original `created_at` / `updated_at` timestamps.
    pub fn apply_weblink_enrichment(
        &mut self,
        object_id: &str,
        meta: &WeblinkMetadata,
        clean_cover_png: Option<&[u8]>,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Option<ObjectDetail>> {
        let existing = match self.get_object_summary_unmasked(object_id, dek) {
            Ok(s) => s,
            Err(AppError::NotFound(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        if existing.is_deleted || existing.type_slug != "weblink" {
            return Ok(None);
        }
        if existing.is_confidential && dek.is_none() {
            return Err(AppError::VaultLocked);
        }
        let Some(raw_url) = existing
            .properties
            .get("url")
            .and_then(|v| v.as_str())
            .and_then(crate::weblink::extract_raw_http_url)
        else {
            return Ok(None);
        };

        let existing_has_cover = existing
            .cover_media_id
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());

        // Persist sanitized cover thumbnail ONLY if live object still lacks a cover image
        let stored_cover_id = if meta.fetched
            && !existing_has_cover
            && let Some(png_bytes) = clean_cover_png
            && !png_bytes.is_empty()
        {
            match self.store_image_asset_with_protection(
                &existing.space_id,
                existing.is_confidential,
                "weblink_cover.png",
                png_bytes,
                crate::win_fs::OriginZone::Internet,
            ) {
                Ok(asset) if asset.preview_kind == "image" => Some(asset.id),
                _ => None,
            }
        } else {
            None
        };

        let patch = crate::weblink::compute_weblink_enrichment_patch(
            &existing.title,
            &existing.subtitle,
            existing.cover_media_id.as_deref(),
            &existing.properties,
            &raw_url,
            meta,
            stored_cover_id,
        );
        if patch.is_empty() {
            return Ok(None);
        }

        let hlc = self.hlc.tick();
        let raw_phlcs: String = self
            .conn
            .prepare_cached("SELECT prop_hlcs_json FROM objects WHERE id = ?1")?
            .query_row(params![object_id], |r| r.get(0))
            .unwrap_or_else(|_| "{}".into());
        let mut prop_hlcs: BTreeMap<String, String> =
            serde_json::from_str(&raw_phlcs).unwrap_or_default();

        let next_title = match patch.title {
            Some(t) => {
                security::validate_text_len(&t, 240, "title")?;
                t
            }
            None => existing.title.clone(),
        };
        let next_subtitle = match patch.subtitle {
            Some(s) => {
                security::validate_text_len(&s, 500, "subtitle")?;
                s
            }
            None => existing.subtitle.clone(),
        };
        let next_cover_media_id = patch
            .cover_media_id
            .or_else(|| existing.cover_media_id.clone());

        let next_props_val = match patch.properties {
            Some(v) => {
                let old_obj = existing.properties.as_object();
                let new_obj = v.as_object();
                if let Some(nm) = new_obj {
                    for (k, nv) in nm {
                        if old_obj.and_then(|om| om.get(k)) != Some(nv) {
                            prop_hlcs.insert(k.clone(), hlc.clone());
                        }
                    }
                }
                v
            }
            None => existing.properties.clone(),
        };
        let properties_plain = serde_json::to_string(&next_props_val)?;
        let prop_hlcs_str = serde_json::to_string(&prop_hlcs)?;

        let fts_needs_rebuild = !existing.is_confidential
            && (next_title != existing.title || next_subtitle != existing.subtitle);

        let stored_title = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            object_id,
            "title",
            &next_title,
        )?;
        let stored_subtitle = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            object_id,
            "subtitle",
            &next_subtitle,
        )?;
        let stored_props = encrypt_field_if_conf(
            existing.is_confidential,
            dek,
            object_id,
            "properties",
            &properties_plain,
        )?;

        let tx = self.conn.transaction()?;
        update_metadata_assets(
            &tx,
            &existing,
            next_cover_media_id.as_deref(),
            &next_props_val,
            &hlc,
        )?;
        tx.prepare_cached(
            "UPDATE objects
             SET title = ?1, subtitle = ?2, cover_media_id = ?3,
                 properties_json = ?4, prop_hlcs_json = ?5,
                 revision = revision + 1, hlc = ?6
             WHERE id = ?7",
        )?
        .execute(params![
            stored_title,
            stored_subtitle,
            next_cover_media_id,
            stored_props,
            prop_hlcs_str,
            &hlc,
            object_id,
        ])?;

        if fts_needs_rebuild {
            rebuild_object_fts_conn(&tx, object_id, dek)?;
        }
        record_sync_change_conn(
            &tx,
            "object",
            object_id,
            Some(&existing.space_id),
            ChangeOp::Upsert,
            &hlc,
        )?;
        tx.commit()?;

        Ok(Some(self.get_object_detail(object_id, dek)?))
    }

    pub fn duplicate_object(
        &mut self,
        object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let orig = self.get_object_detail(object_id, dek)?;
        let o = orig.object;
        let real_title = if o.is_confidential && o.type_slug == "file" {
            self.get_object_summary_unmasked(&o.id, dek)?.title
        } else {
            o.title
        };
        let new_title = format!("{real_title} (Copy)");
        let cloned_blocks: Vec<BlockInput> = orig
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
        self.create_object_with_confidential(
            CreateObjectInput {
                space_id: o.space_id,
                type_id: o.type_id,
                title: new_title,
                subtitle: if o.subtitle.is_empty() {
                    None
                } else {
                    Some(o.subtitle)
                },
                icon: o.icon,
                cover_color: o.cover_color,
                cover_media_id: o.cover_media_id,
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

    /// Migrate an object AND all of its referenced file blobs (cover, primary file, blocks, & retained revisions)
    /// across the Normal (`protection = 0`) <-> Confidential (`protection = 1`) cryptographic boundary!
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
        let mut current_summary = self.get_object_summary_unmasked(object_id, Some(key))?;
        if current_summary.is_confidential == confidential {
            return self.get_object_detail(object_id, Some(key));
        }

        let mut current_blocks = self.load_blocks(object_id, Some(key))?;
        let existing_revs_raw: Vec<(String, String, String, String, String)> = {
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

        // 1. Gather every distinct `asset_id` referenced across live cover, properties, blocks, and revisions
        let mut all_source_assets: HashSet<String> = HashSet::new();
        if let Some(ref cid) = current_summary.cover_media_id {
            all_source_assets.insert(cid.clone());
        }
        collect_props_asset_ids(&current_summary.properties, &mut all_source_assets);
        for b in &current_blocks {
            if matches!(b.block_type.as_str(), "image" | "attachment") {
                collect_props_asset_ids(&b.props, &mut all_source_assets);
            }
        }
        for (_rid, _rt, _rs, rp, rb) in &existing_revs_raw {
            if let Ok(pv) = serde_json::from_str::<Value>(rp) {
                collect_props_asset_ids(&pv, &mut all_source_assets);
            }
            if let Ok(bvec) = serde_json::from_str::<Vec<BlockInput>>(rb) {
                for b in &bvec {
                    if matches!(b.block_type.as_str(), "image" | "attachment") {
                        collect_props_asset_ids(&b.props, &mut all_source_assets);
                    }
                }
            }
        }

        // 2. Prepare re-encrypted target-domain blobs & logical `file_assets` BEFORE mutating object metadata
        let mut asset_remap: HashMap<String, String> = HashMap::new();
        for old_aid in all_source_assets {
            let new_aid = self.clone_asset_to_protection_domain(
                &current_summary.space_id,
                &old_aid,
                confidential,
            )?;
            if new_aid != old_aid {
                asset_remap.insert(old_aid, new_aid);
            }
        }

        if let Some(ref cid) = current_summary.cover_media_id
            && let Some(new_cid) = asset_remap.get(cid)
        {
            current_summary.cover_media_id = Some(new_cid.clone());
        }
        remap_props_assets(&mut current_summary.properties, &asset_remap);
        for b in &mut current_blocks {
            if matches!(b.block_type.as_str(), "image" | "attachment") {
                remap_props_assets(&mut b.props, &asset_remap);
            }
        }

        let now = now_iso();
        let hlc = self.hlc.tick();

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

        let mut text = ObjectText::default();
        for block in &current_blocks {
            text.push(&BlockText::new(
                &block.block_type,
                &block.content,
                &block.props,
            ));
        }
        let word_count = text.word_count;
        let excerpt = text.excerpt(confidential);
        let fts_body = text.fts_body;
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
            updated_blocks.push((
                b.id.clone(),
                b.block_type.clone(),
                stored_content,
                stored_b_props,
                b_props_plain,
            ));
        }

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

        let canonical_url = compute_object_canonical_url(
            &current_summary.type_slug,
            confidential,
            &current_summary.properties,
        );
        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "UPDATE objects
             SET is_confidential = ?1, title = ?2, subtitle = ?3, cover_media_id = ?4, canonical_url = ?5, properties_json = ?6,
                 excerpt = ?7, word_count = ?8, revision = revision + 1, hlc = ?9, updated_at = ?10
             WHERE id = ?11",
        )?
        .execute(params![
            if confidential { 1 } else { 0 },
            stored_title,
            stored_subtitle,
            &current_summary.cover_media_id,
            canonical_url,
            stored_props,
            excerpt,
            word_count,
            &hlc,
            now,
            object_id
        ])?;

        {
            let mut stmt = tx.prepare_cached(
                "UPDATE blocks SET content = ?1, props_json = ?2, hlc = ?3, updated_at = ?4 WHERE id = ?5",
            )?;
            for (bid, _, stored_content, stored_b_props, _) in &updated_blocks {
                stmt.execute(params![stored_content, stored_b_props, &hlc, now, bid])?;
                record_sync_change_conn(
                    &tx,
                    "block",
                    bid,
                    Some(&current_summary.space_id),
                    ChangeOp::Upsert,
                    &hlc,
                )?;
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
            for (rid, rt, rs, rp, rb) in existing_revs_raw {
                let mut rev_props: Value = serde_json::from_str(&rp).unwrap_or_else(|_| json!({}));
                remap_props_assets(&mut rev_props, &asset_remap);
                let rp_remapped = serde_json::to_string(&rev_props)?;

                let mut rev_blocks: Vec<BlockInput> =
                    serde_json::from_str(&rb).unwrap_or_default();
                for b in &mut rev_blocks {
                    if matches!(b.block_type.as_str(), "image" | "attachment") {
                        remap_props_assets(&mut b.props, &asset_remap);
                    }
                }
                let rb_remapped = serde_json::to_string(&rev_blocks)?;

                let st = encrypt_field_if_conf(confidential, Some(key), object_id, "rev_title", &rt)?;
                let ss =
                    encrypt_field_if_conf(confidential, Some(key), object_id, "rev_subtitle", &rs)?;
                let sp = encrypt_field_if_conf(
                    confidential,
                    Some(key),
                    object_id,
                    "rev_properties",
                    &rp_remapped,
                )?;
                let sb = encrypt_field_if_conf(
                    confidential,
                    Some(key),
                    object_id,
                    "rev_blocks",
                    &rb_remapped,
                )?;
                let rev_summary = if confidential {
                    "[Encrypted revision]".to_string()
                } else {
                    let preview: String = rev_blocks
                        .iter()
                        .map(|b| strip_inline_markdown(&b.content))
                        .filter(|s| !s.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    truncate_snippet(&preview, 120)
                };
                stmt.execute(params![
                    st,
                    ss,
                    sp,
                    sb,
                    if confidential { 1 } else { 0 },
                    rev_summary,
                    &rid
                ])?;
                tx.execute(
                    "DELETE FROM revision_asset_refs WHERE revision_id = ?1",
                    params![&rid],
                )?;
                sync_revision_asset_refs_conn(
                    &tx,
                    &current_summary.space_id,
                    &rid,
                    confidential,
                    current_summary.cover_media_id.as_deref(),
                    &rp_remapped,
                    &rev_blocks,
                )?;
            }
        }

        // Atomically switch `object_asset_refs` to the target-domain assets (queues old assets into `gc_candidates`)
        let block_refs: Vec<PreparedBlockRef<'_>> = updated_blocks
            .iter()
            .map(|(bid, btype, _, _, plain_p)| PreparedBlockRef {
                id: bid.as_str(),
                block_type: btype.as_str(),
                plain_props: plain_p.as_str(),
            })
            .collect();
        let desired_slots = extract_object_asset_slots(
            current_summary.cover_media_id.as_deref(),
            &current_summary.properties,
            &block_refs,
        );
        sync_object_asset_refs_conn(
            &tx,
            &current_summary.space_id,
            object_id,
            confidential,
            &desired_slots,
            &hlc,
        )?;

        write_object_fts_conn(
            &tx,
            object_id,
            &current_summary.space_id,
            &current_summary.title,
            &current_summary.subtitle,
            &fts_body,
            confidential,
        )?;
        record_sync_change_conn(
            &tx,
            "object",
            object_id,
            Some(&current_summary.space_id),
            ChangeOp::Upsert,
            &hlc,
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
        let (
            space_id,
            is_confidential,
            current_rev,
            raw_title,
            raw_subtitle,
            raw_props,
            cover_media_id,
        ): (
            String,
            bool,
            i64,
            String,
            String,
            String,
            Option<String>,
        ) = self
            .conn
            .prepare_cached(
                "SELECT space_id, is_confidential, revision, title, subtitle, properties_json, cover_media_id
                 FROM objects WHERE id = ?1",
            )?
            .query_row(params![object_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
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

        let existing_key_map: HashMap<String, String> = existing_blocks
            .iter()
            .map(|b| (b.id.clone(), b.sort_key.clone()))
            .collect();

        // Rust-side $O(m \log m)$ LIS over `existing_key_map`:
        // Preserves unmoved blocks' `sort_key`s and assigns `None` to moved/inserted blocks so
        // dragging block #1000 to position #0 mutates ONLY 1 block instead of rewriting 999!
        let mut enriched_inputs = blocks;
        let incoming_ids: Vec<&str> = enriched_inputs
            .iter()
            .map(|b| b.id.as_deref().unwrap_or(""))
            .collect();
        let lis_keys = crate::sync_primitives::compute_preserved_sort_keys_lis(
            &incoming_ids,
            &existing_key_map,
        );
        for (inp, preserved_sk) in enriched_inputs.iter_mut().zip(lis_keys) {
            inp.sort_key = preserved_sk.map(String::from);
        }

        let prepared = prepare_blocks_payload(object_id, is_confidential, dek, enriched_inputs)?;
        let now = now_iso();

        let blocks_changed = existing_blocks.len() != prepared.blocks.len()
            || existing_blocks
                .iter()
                .zip(existing_props_strs.iter())
                .zip(prepared.blocks.iter())
                .any(|((old, old_ps), new)| {
                    old.id != new.id
                        || old.sort_key != new.sort_key
                        || old.block_type != new.block_type
                        || old.content != new.plain_content
                        || old_ps != &new.plain_props
                });

        if !blocks_changed {
            return Ok(());
        }

        let hlc = self.hlc.tick();

        let plain_props_str = decrypt_field_if_encrypted(dek, object_id, "properties", &raw_props)?;
        let plain_props_val: Value =
            serde_json::from_str(&plain_props_str).unwrap_or_else(|_| json!({}));

        let should_snapshot = !existing_blocks.is_empty()
            && existing_blocks
                .iter()
                .any(|b| !b.content.trim().is_empty() || b.block_type != "paragraph")
            && self.should_record_revision(object_id)?;

        let rev_payload = if should_snapshot {
            let plain_title = decrypt_field_if_encrypted(dek, object_id, "title", &raw_title)?;
            let plain_sub =
                decrypt_field_if_encrypted(dek, object_id, "subtitle", &raw_subtitle)?;
            let old_inputs: Vec<BlockInput> = existing_blocks
                .iter()
                .map(|b| BlockInput {
                    id: Some(b.id.clone()),
                    sort_key: Some(b.sort_key.clone()),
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
                encrypt_field_if_conf(
                    is_confidential,
                    dek,
                    object_id,
                    "rev_subtitle",
                    &plain_sub,
                )?,
                encrypt_field_if_conf(
                    is_confidential,
                    dek,
                    object_id,
                    "rev_properties",
                    &plain_props_str,
                )?,
                encrypt_field_if_conf(
                    is_confidential,
                    dek,
                    object_id,
                    "rev_blocks",
                    &old_blocks_json,
                )?,
                old_block_count,
                summary,
                old_inputs,
            ))
        } else {
            None
        };

        // Distinguish semantic block edits (`sort_key`, `block_type`, `content`, `props`) from local `position` index shift!
        // Inserting 1 block between two blocks leaves `sort_key` of all other 99 blocks UNCHANGED -> ONLY 1 sync delta!
        let mut to_insert: Vec<(String, i64, String, String, String, String)> = Vec::new();
        let mut to_update_semantic: Vec<(String, i64, String, String, String, String)> = Vec::new();
        let mut to_update_pos_only: Vec<(String, i64)> = Vec::new();
        let mut all_block_meta: Vec<(String, String, String)> =
            Vec::with_capacity(prepared.blocks.len());
        let mut kept_ids: HashSet<String> = HashSet::with_capacity(prepared.blocks.len());

        for b in prepared.blocks {
            kept_ids.insert(b.id.clone());
            all_block_meta.push((b.id.clone(), b.block_type.clone(), b.plain_props.clone()));

            if let Some(&(old, old_ps)) = existing_map.get(b.id.as_str()) {
                let semantic_unchanged = old.sort_key == b.sort_key
                    && old.block_type == b.block_type
                    && old.content == b.plain_content
                    && old_ps == b.plain_props;
                if semantic_unchanged {
                    if old.position != b.position {
                        to_update_pos_only.push((b.id, b.position));
                    }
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
                to_update_semantic.push((
                    b.id,
                    b.position,
                    b.sort_key,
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
                    b.sort_key,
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

        let block_refs: Vec<PreparedBlockRef<'_>> = all_block_meta
            .iter()
            .map(|(bid, btype, plain_p)| PreparedBlockRef {
                id: bid.as_str(),
                block_type: btype.as_str(),
                plain_props: plain_p.as_str(),
            })
            .collect();
        let desired_slots = extract_object_asset_slots(
            cover_media_id.as_deref(),
            &plain_props_val,
            &block_refs,
        );

        let sp = self.conn.savepoint()?;

        if let Some((rt, rs, rp, rb, block_cnt, summary, old_inputs)) = rev_payload {
            let rev_id = new_id();
            sp.prepare_cached(
                "INSERT INTO object_revisions
                 (id, object_id, revision, title, subtitle, properties_json, blocks_json, block_count, is_confidential, is_conflict_backup, summary, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10, ?11)",
            )?
            .execute(params![
                &rev_id,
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
            sync_revision_asset_refs_conn(
                &sp,
                &space_id,
                &rev_id,
                is_confidential,
                cover_media_id.as_deref(),
                &plain_props_str,
                &old_inputs,
            )?;
            // Retain latest 30 normal revisions per object while protecting unreviewed conflict backups
            sp.prepare_cached(
                "DELETE FROM object_revisions
                 WHERE object_id = ?1 AND is_conflict_backup = 0 AND id NOT IN (
                     SELECT id FROM object_revisions
                     WHERE object_id = ?1 AND is_conflict_backup = 0
                     ORDER BY created_at DESC LIMIT 30
                 )",
            )?
            .execute(params![object_id])?;
        }

        // Validate & synchronize structured `object_asset_refs`
        sync_object_asset_refs_conn(
            &sp,
            &space_id,
            object_id,
            is_confidential,
            &desired_slots,
            &hlc,
        )?;

        if !removed_ids.is_empty() {
            let mut stmt =
                sp.prepare_cached("DELETE FROM blocks WHERE id = ?1 AND object_id = ?2")?;
            for rid in &removed_ids {
                stmt.execute(params![rid, object_id])?;
                record_sync_change_conn(
                    &sp,
                    "block",
                    rid,
                    Some(&space_id),
                    ChangeOp::Delete,
                    &hlc,
                )?;
            }
        }
        if !to_update_pos_only.is_empty() {
            let mut stmt = sp.prepare_cached(
                "UPDATE blocks SET position = ?1 WHERE id = ?2 AND object_id = ?3",
            )?;
            for (bid, pos) in &to_update_pos_only {
                stmt.execute(params![pos, bid, object_id])?;
            }
        }
        if !to_update_semantic.is_empty() {
            let mut stmt = sp.prepare_cached(
                "UPDATE blocks
                 SET position = ?1, sort_key = ?2, block_type = ?3, content = ?4, props_json = ?5,
                     hlc = ?6,
                     placement_hlc = CASE WHEN sort_key != ?2 THEN ?6 ELSE placement_hlc END,
                     content_hlc = CASE WHEN block_type != ?3 OR content != ?4 OR props_json != ?5 THEN ?6 ELSE content_hlc END,
                     updated_at = ?7
                 WHERE id = ?8 AND object_id = ?9",
            )?;
            for (bid, pos, skey, btype, content, props_str) in &to_update_semantic {
                stmt.execute(params![
                    pos, skey, btype, content, props_str, &hlc, now, bid, object_id
                ])?;
                record_sync_change_conn(
                    &sp,
                    "block",
                    bid,
                    Some(&space_id),
                    ChangeOp::Upsert,
                    &hlc,
                )?;
            }
        }
        if !to_insert.is_empty() {
            let mut stmt = sp.prepare_cached(
                "INSERT INTO blocks (id, object_id, position, sort_key, block_type, content, props_json, hlc, placement_hlc, content_hlc, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?8, ?9, ?10)",
            )?;
            for (bid, pos, skey, btype, content, props_str) in &to_insert {
                stmt.execute(params![
                    bid, object_id, pos, skey, btype, content, props_str, &hlc, now, now
                ])?;
                record_sync_change_conn(
                    &sp,
                    "block",
                    bid,
                    Some(&space_id),
                    ChangeOp::Upsert,
                    &hlc,
                )?;
            }
        }

        let mut all_links = prepared.extracted_links;
        let plain_title_for_link =
            decrypt_field_or_placeholder(dek, object_id, "title", &raw_title, "");
        let link_ctx = if !prepared.fts_body.trim().is_empty() {
            prepared.fts_body.as_str()
        } else {
            plain_title_for_link.as_str()
        };
        all_links.extend(extract_property_links(
            object_id,
            is_confidential,
            dek,
            &plain_props_val,
            link_ctx,
        )?);
        sync_object_links_conn(&sp, &space_id, object_id, all_links, &now)?;

        sp.prepare_cached(
            "UPDATE objects
             SET word_count = ?1, excerpt = ?2, revision = revision + 1, hlc = ?3, updated_at = ?4
             WHERE id = ?5",
        )?
        .execute(params![
            prepared.word_count,
            prepared.excerpt,
            &hlc,
            now,
            object_id
        ])?;

        write_object_fts_conn(
            &sp,
            object_id,
            &space_id,
            &raw_title,
            &raw_subtitle,
            &prepared.fts_body,
            is_confidential,
        )?;
        record_sync_change_conn(
            &sp,
            "object",
            object_id,
            Some(&space_id),
            ChangeOp::Upsert,
            &hlc,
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
        let hlc = self.hlc.tick();
        let space_id: Option<String> = self
            .conn
            .prepare_cached("SELECT space_id FROM objects WHERE id = ?1")?
            .query_row(params![object_id], |r| r.get(0))
            .optional()?;
        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "UPDATE objects SET deleted_at = ?1, pinned = 0, revision = revision + 1, hlc = ?2, updated_at = ?1 WHERE id = ?3",
        )?
        .execute(params![now, &hlc, object_id])?;
        delete_object_fts_conn(&tx, object_id)?;
        record_sync_change_conn(
            &tx,
            "object",
            object_id,
            space_id.as_deref(),
            ChangeOp::Upsert,
            &hlc,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn restore_object(&mut self, object_id: &str, dek: Option<&[u8; 32]>) -> AppResult<()> {
        let now = now_iso();
        let hlc = self.hlc.tick();
        let space_id: Option<String> = self
            .conn
            .prepare_cached("SELECT space_id FROM objects WHERE id = ?1")?
            .query_row(params![object_id], |r| r.get(0))
            .optional()?;
        let tx = self.conn.transaction()?;
        tx.prepare_cached(
            "UPDATE objects SET deleted_at = NULL, revision = revision + 1, hlc = ?1, updated_at = ?2 WHERE id = ?3",
        )?
        .execute(params![&hlc, now, object_id])?;
        rebuild_object_fts_conn(&tx, object_id, dek)?;
        record_sync_change_conn(
            &tx,
            "object",
            object_id,
            space_id.as_deref(),
            ChangeOp::Upsert,
            &hlc,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Permanently delete an object from SQLite.
    /// `ON DELETE CASCADE` on `object_asset_refs` and `object_revisions` -> `revision_asset_refs`
    /// automatically fires SQLite triggers to enqueue candidate assets into `gc_candidates` without
    /// breaking shared blobs held by other pages, templates, or snapshots!
    pub fn purge_object(&mut self, object_id: &str, _dek: Option<&[u8; 32]>) -> AppResult<()> {
        let space_id: Option<String> = self
            .conn
            .prepare_cached("SELECT space_id FROM objects WHERE id = ?1")?
            .query_row(params![object_id], |r| r.get(0))
            .optional()?;
        let block_ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT id FROM blocks WHERE object_id = ?1")?;
            let rows = stmt.query_map(params![object_id], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let hlc = self.hlc.tick();
        let tx = self.conn.transaction()?;
        delete_object_fts_conn(&tx, object_id)?;
        tx.prepare_cached("DELETE FROM objects WHERE id = ?1")?
            .execute(params![object_id])?;
        for bid in block_ids {
            record_sync_change_conn(
                &tx,
                "block",
                &bid,
                space_id.as_deref(),
                ChangeOp::Delete,
                &hlc,
            )?;
        }
        record_sync_change_conn(
            &tx,
            "object",
            object_id,
            space_id.as_deref(),
            ChangeOp::Delete,
            &hlc,
        )?;
        compact_unpaired_tombstones_conn(&tx, 5000)?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_blocks(&self, object_id: &str, dek: Option<&[u8; 32]>) -> AppResult<Vec<Block>> {
        load_blocks_conn(&self.conn, object_id, dek)
    }

    /// Internal unmasked summary reader (used when opening the confidential `File` object itself).
    pub(super) fn get_object_summary_unmasked(
        &self,
        object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectSummary> {
        let raw = self
            .conn
            .prepare_cached(
                "SELECT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                        o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                        o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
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

    pub fn get_object_summary(
        &self,
        object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectSummary> {
        let mut obj = self.get_object_summary_unmasked(object_id, dek)?;
        mask_confidential_file_in_list(&mut obj);
        Ok(obj)
    }

    pub fn get_object_detail(
        &self,
        object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<ObjectDetail> {
        let object = self.get_object_summary_unmasked(object_id, dek)?;
        if object.is_confidential && dek.is_none() {
            return Err(AppError::VaultLocked);
        }
        let blocks = self.load_blocks(object_id, dek)?;
        let backlinks = self.get_backlinks(object_id, dek)?;
        let outgoing_links = self.get_outgoing_links(object_id, dek)?;
        let asset_refs = self.load_object_asset_refs_map(object_id)?;
        let has_conflict_backups: bool = self
            .conn
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM object_revisions WHERE object_id = ?1 AND is_conflict_backup = 1)",
            )?
            .query_row(params![object_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;

        Ok(ObjectDetail {
            object,
            blocks,
            backlinks,
            outgoing_links,
            asset_refs,
            has_conflict_backups,
        })
    }

    pub fn get_backlinks(
        &self,
        target_object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<BacklinkItem>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT o.id, o.title, ot.name, ot.icon, ot.color, o.daily_date,
                    l.source_block_id, l.link_kind, l.context_snippet, o.updated_at, o.is_confidential, ot.slug, o.properties_json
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
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                src_id,
                raw_title,
                tname,
                ticon,
                tcolor,
                ddate,
                sbid,
                kind,
                raw_snip,
                updated,
                is_conf,
                tslug,
                raw_props,
            ) = r?;
            let source_title = if is_conf && tslug == "file" {
                "機密ファイル".to_string()
            } else if is_conf && security::is_encrypted_token(&raw_title) {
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
            let source_highlight_color = if tslug == "highlight" && !is_conf {
                serde_json::from_str::<Value>(&raw_props)
                    .ok()
                    .and_then(|v| {
                        v.get("highlightColor")
                            .and_then(|c| c.as_str())
                            .map(String::from)
                    })
            } else {
                None
            };
            out.push(BacklinkItem {
                source_object_id: src_id,
                source_title,
                source_type_slug: tslug,
                source_type_name: tname,
                source_type_icon: ticon,
                source_type_color: tcolor,
                source_daily_date: ddate,
                source_block_id: sbid,
                link_kind: kind,
                context_snippet,
                source_highlight_color,
                updated_at: updated,
            });
        }
        Ok(out)
    }

    /// O(1) indexed lookup of non-confidential, non-deleted Weblinks matching the normalized URL.
    pub fn find_weblinks_by_url(
        &self,
        space_id: &str,
        raw_url: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<ObjectSummary>> {
        let Some(canon) = crate::weblink::canonical_compare_url(raw_url) else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare_cached(
            "SELECT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                    o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                    o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                    o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                    0 AS bl_cnt,
                    o.revision, o.created_day, o.created_at, o.updated_at
             FROM objects o
             JOIN object_types ot ON ot.id = o.type_id
             WHERE o.space_id = ?1 AND o.canonical_url = ?2
               AND o.deleted_at IS NULL AND o.is_confidential = 0
               AND ot.slug = 'weblink'
             ORDER BY o.updated_at DESC
             LIMIT 20",
        )?;
        let rows = stmt.query_map(params![space_id, canon], map_raw_object_summary)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(finalize_object_summary(r?, dek)?);
        }
        self.hydrate_object_summaries(&mut out)?;
        Ok(out)
    }

    /// Lists Highlights and clipped Files linked to a source object (`link_kind = 'source'`).
    pub fn list_source_children(
        &self,
        source_object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<ObjectSummary>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                    o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                    o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
                    o.pinned, o.is_confidential, o.deleted_at, o.word_count,
                    0 AS bl_cnt,
                    o.revision, o.created_day, o.created_at, o.updated_at
             FROM object_links l
             JOIN objects o ON o.id = l.source_object_id
             JOIN object_types ot ON ot.id = o.type_id
             WHERE l.target_object_id = ?1 AND l.link_kind = 'source'
               AND o.deleted_at IS NULL AND o.is_confidential = 0
             ORDER BY o.created_at DESC
             LIMIT 100",
        )?;
        let rows = stmt.query_map(params![source_object_id], map_raw_object_summary)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(finalize_object_summary(r?, dek)?);
        }
        self.hydrate_object_summaries(&mut out)?;
        Ok(out)
    }

    pub fn ensure_type_id_by_slug(&self, space_id: &str, slug: &str) -> AppResult<String> {
        if let Some(id) = self
            .conn
            .prepare_cached("SELECT id FROM object_types WHERE space_id = ?1 AND slug = ?2 LIMIT 1")?
            .query_row(params![space_id, slug], |r| r.get::<_, String>(0))
            .optional()?
        {
            return Ok(id);
        }
        if slug == "highlight" {
            return Self::ensure_highlight_type_for_space_conn(&self.conn, space_id);
        }
        Err(AppError::NotFound(format!("object type '{slug}'")))
    }

    pub fn get_persisted_active_space_id(&self) -> AppResult<Option<String>> {
        let val: Option<String> = self
            .conn
            .prepare_cached("SELECT value_json FROM app_settings WHERE key = 'activeSpaceId'")?
            .query_row([], |r| r.get(0))
            .optional()?;
        if let Some(raw) = val
            && let Ok(Value::String(sid)) = serde_json::from_str::<Value>(&raw)
            && !sid.trim().is_empty()
        {
            return Ok(Some(sid));
        }
        let first: Option<String> = self
            .conn
            .prepare_cached("SELECT id FROM spaces ORDER BY created_at ASC LIMIT 1")?
            .query_row([], |r| r.get(0))
            .optional()?;
        Ok(first)
    }

    pub fn get_outgoing_links(
        &self,
        source_object_id: &str,
        dek: Option<&[u8; 32]>,
    ) -> AppResult<Vec<ObjectSummary>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
                    o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
                    o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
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
            let mut s = finalize_object_summary(r?, dek)?;
            mask_confidential_file_in_list(&mut s);
            out.push(s);
        }
        self.hydrate_object_summaries(&mut out)?;
        Ok(out)
    }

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
        const SUMMARY_COLUMNS: &str =
            "o.id, o.space_id, o.type_id, ot.slug, ot.name, ot.icon, ot.color,
             o.title, o.subtitle, o.icon, o.cover_color, o.cover_media_id,
             o.wide_mode, o.daily_date, o.properties_json, o.excerpt,
             o.pinned, o.is_confidential, o.deleted_at, o.word_count,
             0 AS bl_cnt, o.revision, o.created_day, o.created_at, o.updated_at";
        let mut sql = String::from(
            "FROM objects o JOIN object_types ot ON ot.id = o.type_id WHERE o.space_id = ?1",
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

        let search = filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let by_title = filter.sort_by.as_deref() == Some("title");
        // Ordinary spaces can still filter, sort and paginate entirely in SQLite.
        let has_private = (by_title || (dek.is_some() && search.is_some()))
            && self.conn.prepare_cached(if include_deleted {
                "SELECT 1 FROM objects WHERE space_id = ?1 AND is_confidential = 1 AND deleted_at IS NOT NULL LIMIT 1"
            } else {
                "SELECT 1 FROM objects WHERE space_id = ?1 AND is_confidential = 1 AND deleted_at IS NULL LIMIT 1"
            })?.exists([&filter.space_id])?;
        let mut private_terms = Vec::new();
        if let Some(query) = search {
            let tokens = search_tokens(query);
            let fts = if !include_deleted && query.chars().count() <= 160 {
                unigram_query(&tokens)
            } else {
                None
            };
            let param = boxed_params.len() + 1;
            sql.push_str(" AND (");
            if has_private && dek.is_some() {
                private_terms = if fts.is_some() {
                    tokens
                        .iter()
                        .map(|term| normalize_search_text(term))
                        .collect()
                } else {
                    vec![normalize_search_text(query)]
                };
                sql.push_str("(o.is_confidential = 1 AND ot.slug != 'file') OR ");
            }
            sql.push_str("(o.is_confidential = 0 AND ");
            if let Some(fts) = fts {
                boxed_params.push(fts.into());
                sql.push_str(&format!(
                    "o.rowid IN (SELECT rowid FROM objects_fts_unigram WHERE space_id = ?1 AND objects_fts_unigram MATCH ?{param})"
                ));
            } else {
                let literal = query
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_");
                boxed_params.push(format!("%{literal}%").into());
                sql.push_str(&format!(
                    "(o.title LIKE ?{param} ESCAPE '\\' OR o.subtitle LIKE ?{param} ESCAPE '\\' OR o.excerpt LIKE ?{param} ESCAPE '\\')"
                ));
            }
            sql.push_str("))");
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
        let limit = filter.limit.unwrap_or(500).clamp(1, 2000) as usize;
        let offset = filter.offset.unwrap_or(0).max(0) as usize;
        let sort_display_titles = by_title && has_private;
        if !sort_display_titles {
            sql.push_str(&format!(" ORDER BY {order_col} {order_dir}, o.id ASC"));
        }

        if sort_display_titles || !private_terms.is_empty() {
            // Ciphertext order is unrelated to the displayed titles. Choose the page from
            // lightweight rows first, then load properties and relations for that page only.
            let mut stmt = self.conn.prepare(&format!(
                "SELECT o.id, o.is_confidential, o.title, o.subtitle, ot.slug {sql}"
            ))?;
            let mut rows = stmt.query(rusqlite::params_from_iter(&boxed_params))?;
            let mut candidates = Vec::new();
            let mut skipped = 0;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let confidential: bool = row.get(1)?;
                let title = if confidential {
                    let title = if row.get::<_, String>(4)? == "file" {
                        "機密ファイル".to_string()
                    } else {
                        decrypt_field_or_placeholder(
                            dek,
                            &id,
                            "title",
                            &row.get::<_, String>(2)?,
                            "[Encrypted Object]",
                        )
                    };
                    if let Some(key) = dek
                        && !private_terms.is_empty()
                    {
                        let subtitle = decrypt_field_or_placeholder(
                            dek,
                            &id,
                            "subtitle",
                            &row.get::<_, String>(3)?,
                            "",
                        );
                        if confidential_match(
                            &self.conn,
                            &id,
                            &title,
                            &subtitle,
                            &private_terms,
                            key,
                        )?
                        .is_none()
                        {
                            continue;
                        }
                    }
                    title
                } else if sort_display_titles {
                    row.get(2)?
                } else {
                    String::new()
                };
                if !sort_display_titles && skipped < offset {
                    skipped += 1;
                    continue;
                }
                candidates.push((
                    id,
                    if sort_display_titles {
                        title.to_lowercase()
                    } else {
                        String::new()
                    },
                ));
                if !sort_display_titles && candidates.len() == limit {
                    break;
                }
            }
            if sort_display_titles {
                candidates.sort_unstable_by(|(aid, a), (bid, b)| {
                    let cmp = if order_dir == "ASC" {
                        a.cmp(b)
                    } else {
                        b.cmp(a)
                    };
                    cmp.then_with(|| aid.cmp(bid))
                });
            }
            let ids: Vec<_> = candidates
                .into_iter()
                .skip(offset - skipped)
                .take(limit)
                .map(|(id, _)| id)
                .collect();
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            boxed_params = vec![serde_json::to_string(&ids)?.into()];
            sql = String::from(
                "FROM json_each(?1) page
                 JOIN objects o ON o.id = page.value
                 JOIN object_types ot ON ot.id = o.type_id
                 ORDER BY page.key",
            );
        } else {
            sql.push_str(&format!(" LIMIT {limit} OFFSET {offset}"));
        }

        let mut stmt = self
            .conn
            .prepare(&format!("SELECT {SUMMARY_COLUMNS} {sql}"))?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(boxed_params),
            map_raw_object_summary,
        )?;
        let mut out = Vec::new();
        for row in rows {
            let mut obj = finalize_object_summary(row?, dek)?;
            mask_confidential_file_in_list(&mut obj);
            out.push(obj);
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
