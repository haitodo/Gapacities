use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::helpers::{
    BlockIndex, decrypt_field_if_encrypted, extract_property_links, load_blocks_conn, now_iso,
    sync_object_links_conn,
};
use super::media::{apply_object_asset_refs_conn, block_asset_id, extract_object_asset_slots};
use super::search::{delete_object_fts_conn, write_object_fts_conn};
use crate::ast::extract_inline_tag_ids;
use crate::error::AppResult;

struct SyncedObject {
    space_id: String,
    title: String,
    subtitle: String,
    cover_id: Option<String>,
    properties: String,
    confidential: bool,
    deleted: bool,
}

/// Rebuild derived data after a remote merge, inside the caller's savepoint.
/// These writes must not enqueue new local sync operations.
pub(crate) fn reconcile_object_derived_indexes(
    conn: &Connection,
    object_id: &str,
    dek: Option<&[u8; 32]>,
) -> AppResult<()> {
    let Some(obj) = conn
        .prepare_cached(
            "SELECT space_id, title, subtitle, cover_media_id, properties_json,
                is_confidential, deleted_at IS NOT NULL
         FROM objects WHERE id = ?1",
        )?
        .query_row([object_id], |row| {
            Ok(SyncedObject {
                space_id: row.get(0)?,
                title: row.get(1)?,
                subtitle: row.get(2)?,
                cover_id: row.get(3)?,
                properties: row.get(4)?,
                confidential: row.get(5)?,
                deleted: row.get(6)?,
            })
        })
        .optional()?
    else {
        return Ok(());
    };

    if obj.confidential && dek.is_none() {
        // Keep existing references until the pending confidential operations are applied.
        return delete_object_fts_conn(conn, object_id);
    }
    let raw_props = if obj.confidential {
        decrypt_field_if_encrypted(dek, object_id, "properties", &obj.properties)?
    } else {
        obj.properties
    };
    let props: Value = serde_json::from_str(&raw_props).unwrap_or_default();
    let mut assets = extract_object_asset_slots(obj.cover_id.as_deref(), &props, &[]);
    let mut index = BlockIndex::new(object_id, obj.confidential, dek);
    let mut blocks = load_blocks_conn(conn, object_id, dek)?;
    // Equal sort keys from parallel edits must resolve identically on every device.
    blocks.sort_unstable_by(|a, b| a.sort_key.cmp(&b.sort_key).then_with(|| a.id.cmp(&b.id)));
    let mut position = conn.prepare_cached("UPDATE blocks SET position = ?1 WHERE id = ?2")?;
    let mut tag = conn.prepare_cached(
        "INSERT OR IGNORE INTO object_tags (object_id, tag_id, hlc)
         SELECT ?1, id, '' FROM tags WHERE id = ?2 AND space_id = ?3",
    )?;
    for (i, block) in blocks.iter().enumerate() {
        if block.position != i as i64 {
            position.execute(params![i as i64, block.id])?;
        }
        index.push(&block.id, &block.block_type, &block.content, &block.props)?;
        for tag_id in extract_inline_tag_ids(&block.content, &block.props) {
            tag.execute(params![object_id, tag_id, obj.space_id])?;
        }
        if matches!(block.block_type.as_str(), "image" | "attachment")
            && let Some(asset_id) = block_asset_id(&block.props)
        {
            assets.push((format!("block:{}", block.id), asset_id.to_owned()));
        }
    }

    let title;
    let context = if !index.text.fts_body.trim().is_empty() {
        &index.text.fts_body
    } else if obj.confidential {
        title = decrypt_field_if_encrypted(dek, object_id, "title", &obj.title)?;
        &title
    } else {
        &obj.title
    };
    index.links.extend(extract_property_links(
        object_id,
        obj.confidential,
        dek,
        &props,
        context,
    )?);
    sync_object_links_conn(conn, &obj.space_id, object_id, index.links, &now_iso())?;

    apply_object_asset_refs_conn(
        conn,
        &obj.space_id,
        object_id,
        obj.confidential,
        &assets,
        None,
    )?;
    conn.prepare_cached(
        "UPDATE objects SET excerpt = ?1, word_count = ?2, revision = revision + 1 WHERE id = ?3",
    )?
    .execute(params![
        index.text.excerpt(obj.confidential),
        index.text.word_count,
        object_id
    ])?;

    if obj.deleted || obj.confidential {
        return delete_object_fts_conn(conn, object_id);
    }
    write_object_fts_conn(
        conn,
        object_id,
        &obj.space_id,
        &obj.title,
        &obj.subtitle,
        &index.text.fts_body,
        false,
    )
}
