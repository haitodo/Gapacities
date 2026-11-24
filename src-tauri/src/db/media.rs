use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::blob_store;
use crate::error::AppResult;
use crate::models::*;
use crate::security;

use super::helpers::{decrypt_field_if_encrypted, new_id, now_iso};
use super::Database;

impl Database {
    // ---------- Encrypted External CAS Media Storage (vault/blobs/<prefix>/<sha256>.gblob) ----------

    pub fn store_image_asset(
        &mut self,
        space_id: &str,
        filename: &str,
        bytes: &[u8],
    ) -> AppResult<MediaAssetPayload> {
        let safe_name = security::validate_safe_filename(filename)?;
        let mime = security::sniff_safe_image_mime(bytes)?;
        let hash = security::sha256_hex(bytes);

        // Always ensure encrypted CAS blob exists on disk first (idempotent if already stored)
        blob_store::write_encrypted_blob(&self.vault_dir, &self.media_key, &hash, bytes)?;

        // Deduplicate identical image assets already indexed in this space
        let existing: Option<(String, String, i64)> = self
            .conn
            .prepare_cached(
                "SELECT id, filename, size_bytes FROM media_assets
                 WHERE space_id = ?1 AND sha256 = ?2
                 LIMIT 1",
            )?
            .query_row(params![space_id, hash], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?;
        if let Some((existing_id, existing_name, existing_size)) = existing {
            return Ok(MediaAssetPayload {
                id: existing_id,
                filename: existing_name,
                mime_type: mime.to_string(),
                size_bytes: existing_size,
                sha256: hash,
            });
        }

        let id = new_id();
        let now = now_iso();
        let sp = self.conn.savepoint()?;
        sp.prepare_cached(
            "INSERT INTO media_assets (id, space_id, filename, mime_type, size_bytes, sha256, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            id,
            space_id,
            safe_name,
            mime,
            bytes.len() as i64,
            hash,
            now
        ])?;
        sp.commit()?;

        Ok(MediaAssetPayload {
            id,
            filename: safe_name,
            mime_type: mime.to_string(),
            size_bytes: bytes.len() as i64,
            sha256: hash,
        })
    }

    /// Read & authenticate raw image bytes from the external AES-256-GCM CAS blob store (zero Base64!).
    pub fn load_image_bytes(&self, media_id: &str) -> AppResult<(String, String, i64, String, Vec<u8>)> {
        let (filename, mime_type, size_bytes, stored_sha): (String, String, i64, String) = self
            .conn
            .prepare_cached(
                "SELECT filename, mime_type, size_bytes, sha256
                 FROM media_assets WHERE id = ?1",
            )?
            .query_row(params![media_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;

        let bytes = blob_store::read_decrypted_blob(&self.vault_dir, &self.media_key, &stored_sha)?;
        Ok((filename, mime_type, size_bytes, stored_sha, bytes))
    }

    pub fn load_image_asset(&self, media_id: &str) -> AppResult<MediaAssetPayload> {
        let (filename, mime_type, size_bytes, sha256): (String, String, i64, String) = self
            .conn
            .prepare_cached(
                "SELECT filename, mime_type, size_bytes, sha256
                 FROM media_assets WHERE id = ?1",
            )?
            .query_row(params![media_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
        Ok(MediaAssetPayload {
            id: media_id.to_string(),
            filename,
            mime_type,
            size_bytes,
            sha256,
        })
    }

    pub fn total_media_bytes(&self) -> u64 {
        blob_store::total_blobs_disk_bytes(&self.vault_dir)
    }
}

/// Delete candidate media assets if no remaining object cover or image block in the space references them.
/// Returns SHA-256 digests that have zero remaining `media_assets` rows across ALL spaces so the caller
/// can safely delete the corresponding `.gblob` files from `vault/blobs/` AFTER committing the transaction.
/// Conservatively skips GC when locked confidential objects exist in the space (`dek.is_none()`).
pub(super) fn gc_orphaned_media_assets_conn(
    conn: &Connection,
    space_id: &str,
    candidates: &[String],
    dek: Option<&[u8; 32]>,
) -> AppResult<Vec<String>> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let has_conf: bool = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM objects WHERE space_id = ?1 AND is_confidential = 1)")?
        .query_row(params![space_id], |r| Ok(r.get::<_, i64>(0)? != 0))?;
    if has_conf && dek.is_none() {
        return Ok(Vec::new());
    }

    let mut remaining: HashSet<&str> = candidates.iter().map(String::as_str).collect();

    // 1. Check `objects.cover_media_id`
    {
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT cover_media_id FROM objects WHERE space_id = ?1 AND cover_media_id IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![space_id], |r| r.get::<_, String>(0))?;
        for r in rows {
            let cid = r?;
            remaining.remove(cid.as_str());
            if remaining.is_empty() {
                return Ok(Vec::new());
            }
        }
    }

    // 2. Check `blocks` (`block_type = 'image'`, indexed by idx_blocks_image)
    {
        let mut stmt = conn.prepare_cached(
            "SELECT b.object_id, b.props_json, o.is_confidential
             FROM blocks b
             JOIN objects o ON o.id = b.object_id
             WHERE o.space_id = ?1 AND b.block_type = 'image'",
        )?;
        let rows = stmt.query_map(params![space_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0))
        })?;
        for r in rows {
            let (oid, raw_props, is_conf) = r?;
            let props_str = if is_conf && raw_props.starts_with(security::ENCRYPTED_PREFIX) {
                match decrypt_field_if_encrypted(dek, &oid, "block_props", &raw_props) {
                    Ok(p) => p,
                    Err(_) => return Ok(Vec::new()), // Conservative abort if decryption fails
                }
            } else {
                raw_props
            };
            if let Ok(v) = serde_json::from_str::<Value>(&props_str)
                && let Some(mid) = v.get("mediaId").and_then(|m| m.as_str())
            {
                remaining.remove(mid);
                if remaining.is_empty() {
                    return Ok(Vec::new());
                }
            }
        }
    }

    // Delete verified unreferenced metadata rows & collect candidate SHA-256 hashes for post-commit blob removal
    let mut candidate_shas: HashSet<String> = HashSet::new();
    let mut sha_stmt = conn.prepare_cached(
        "SELECT sha256 FROM media_assets WHERE id = ?1 AND space_id = ?2",
    )?;
    let mut del_stmt =
        conn.prepare_cached("DELETE FROM media_assets WHERE id = ?1 AND space_id = ?2")?;
    for orphan_id in remaining {
        if let Some(sha) = sha_stmt
            .query_row(params![orphan_id, space_id], |r| r.get::<_, String>(0))
            .optional()?
        {
            candidate_shas.insert(sha);
        }
        del_stmt.execute(params![orphan_id, space_id])?;
    }

    // Only unlink `.gblob` files whose sha256 is no longer referenced by ANY space in the vault
    let mut unreferenced_shas = Vec::new();
    let mut exists_stmt =
        conn.prepare_cached("SELECT EXISTS(SELECT 1 FROM media_assets WHERE sha256 = ?1)")?;
    for sha in candidate_shas {
        let still_used: bool = exists_stmt.query_row(params![&sha], |r| Ok(r.get::<_, i64>(0)? != 0))?;
        if !still_used {
            unreferenced_shas.push(sha);
        }
    }
    Ok(unreferenced_shas)
}

