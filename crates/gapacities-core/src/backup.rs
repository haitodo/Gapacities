//! Gapacities Storage Engine v2 — Immutable Snapshots (`retained_blobs.gbin`),
//! `.gcap` v6 Streaming Archive (`GCAP0006` + `VACUUM` Slack Purge + Zero-Re-Encrypt Verified Blobs),
//! Vault Health Diagnostics, & Safe Markdown/JSON Export/Import.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{limits::Limit, params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};
use zeroize::Zeroizing;

use crate::blob_store::{self, DomainAttachmentKeys};
use crate::db::{sniff_and_stage_reader, strip_mention_markup, Database};
use crate::error::{AppError, AppResult};
use crate::models::{
    BackupSnapshotInfo, BlockInput, CapacitiesImportOptions, CreateObjectInput, CreateTagInput,
    ImportBundleReport, ListObjectsFilter, ObjectType, VaultHealthReport,
};
use crate::security;
use crate::sync_primitives::HlcClock;
use crate::vault_crypto::{
    self, parse_hex_id_128, GenerationSubkeys, LockedKey, GEN_DB_FILE, GEN_KEY_FILE,
    GEN_RETAINED_BLOBS_FILE, GEN_SHA_FILE, GEN_SUBKEYS_FILE, VAULTS_DIR_NAME,
};
use crate::win_fs::{self, OriginZone};

const MAX_RETAINED_AUTO_SNAPSHOTS: usize = 25;
const MAX_RETAINED_MANUAL_SNAPSHOTS: usize = 25;
const MAX_RETAINED_PRE_SNAPSHOTS: usize = 10;
const MAX_RETAINED_INACTIVE_LIVE: usize = 5;
const MAX_IMPORT_FILES: usize = 10_000;
const MAX_IMPORT_DEPTH: usize = 32;
const IMPORT_TX_BATCH_SIZE: usize = 100;
const MAX_IMPORT_MD_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMPORT_JSON_BYTES: u64 = 128 * 1024 * 1024;

const GCAP_MANIFEST_VERSION: u32 = 6;
const MAX_GCAP_DB_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB
const MAX_GCAP_BLOBS: u64 = 1_000_000;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupBundleManifest {
    version: u32,
    created_at: String,
    db_sha256: String,
    db_size: u64,
    blob_count: u64,
    total_blob_disk_bytes: u64,
}

/// Staged `.gcap` v6 archive verified outside the global runtime mutex.
pub struct StagedGcapImport {
    pub _staging: TempDir,
    pub staged_db: PathBuf,
    pub staged_blobs_root: PathBuf,
    pub staged_blob_ids: Vec<String>,
    pub ephemeral_key: LockedKey,
    pub subkeys: GenerationSubkeys,
}

// ---------- Snapshot Retained-Blob Manifests (`retained_blobs.gbin`) ----------

fn write_retained_blobs_manifest(
    conn: &Connection,
    vmk: &LockedKey,
    gen_name: &str,
    dest_path: &Path,
) -> AppResult<()> {
    let mut stmt = conn.prepare("SELECT blob_id FROM blobs WHERE state != 'deleting' ORDER BY blob_id ASC")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut raw = Vec::new();
    for r in rows {
        let hex = r?;
        let id_bytes = parse_hex_id_128(&hex)?;
        raw.extend_from_slice(&id_bytes);
    }
    let aad = format!("gapacities:retained_blobs:v2:{gen_name}");
    let token = security::encrypt_bytes_to_token(vmk.as_bytes(), &raw, aad.as_bytes())?;
    vault_crypto::atomic_write_file(dest_path, token.as_bytes())
}

fn read_retained_blobs_manifest(
    vmk: &LockedKey,
    gen_name: &str,
    manifest_path: &Path,
) -> AppResult<Vec<String>> {
    let token = fs::read_to_string(manifest_path).map_err(|_| {
        AppError::Integrity(format!(
            "Snapshot retained-blob manifest is missing for generation {gen_name}"
        ))
    })?;
    let aad = format!("gapacities:retained_blobs:v2:{gen_name}");
    let raw = security::decrypt_token_to_bytes(vmk.as_bytes(), token.trim(), aad.as_bytes())?;
    if !raw.len().is_multiple_of(16) {
        return Err(AppError::Integrity(
            "Corrupted retained_blobs.gbin byte length".into(),
        ));
    }
    let mut out = Vec::with_capacity(raw.len() / 16);
    for chunk in raw.chunks_exact(16) {
        out.push(security::bytes_to_hex(chunk));
    }
    Ok(out)
}

/// Collect the union of all `blob_id`s pinned by non-active snapshot generations in `vault-v2/vaults/`.
/// Conservative fail-safe: if ANY valid snapshot directory lacks or fails authentication on `retained_blobs.gbin`
/// (and cannot be read directly), returns `Err` so GC holds rather than risking deleting snapshot-referenced blobs!
pub fn collect_snapshot_retained_blobs(
    vault_dir: &Path,
    active_gen: Option<&str>,
    vmk: &LockedKey,
) -> AppResult<HashSet<String>> {
    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    if !vaults_dir.is_dir() {
        return Ok(HashSet::new());
    }
    let mut retained = HashSet::new();
    for entry in fs::read_dir(&vaults_dir)? {
        let entry = entry?;
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if name.starts_with(".tmp") || active_gen == Some(name.as_str()) {
            continue;
        }
        if vault_crypto::parse_generation_name(&name).is_none() {
            continue;
        }
        let gen_dir = entry.path();
        if !gen_dir.join(GEN_DB_FILE).is_file() {
            continue;
        }
        let manifest_path = gen_dir.join(GEN_RETAINED_BLOBS_FILE);
        if manifest_path.is_file() {
            for bid in read_retained_blobs_manifest(vmk, &name, &manifest_path)? {
                retained.insert(bid);
            }
        } else {
            // Prior `live-*` generation without `retained_blobs.gbin`: read directly via wrapped `key.gkey`
            let key_path = gen_dir.join(GEN_KEY_FILE);
            let wrapped = fs::read_to_string(&key_path).map_err(|_| {
                AppError::Integrity(format!("Missing key.gkey in inactive generation {name}"))
            })?;
            let gkey = vault_crypto::unwrap_generation_key(vmk, &name, &wrapped)?;
            let conn = vault_crypto::open_encrypted_connection(
                &gen_dir.join(GEN_DB_FILE),
                gkey.as_bytes(),
                true,
            )?;
            let mut stmt = conn.prepare("SELECT blob_id FROM blobs")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            for r in rows {
                retained.insert(r?);
            }
        }
    }
    Ok(retained)
}

/// Remove all non-active snapshot directories in `vault-v2/vaults/` (explicit user space reclamation).
pub fn purge_all_inactive_snapshots(
    vault_dir: &Path,
    active_gen: Option<&str>,
) -> AppResult<usize> {
    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    if !vaults_dir.is_dir() {
        return Ok(0);
    }
    let mut removed = 0usize;
    for entry in fs::read_dir(&vaults_dir)?.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if active_gen == Some(name.as_str()) {
            continue;
        }
        if vault_crypto::parse_generation_name(&name).is_some()
            && fs::remove_dir_all(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    Ok(removed)
}

// ---------- Local Encrypted Generation Snapshots ----------

pub fn needs_auto_snapshot(vault_dir: &Path, active_gen: Option<&str>) -> bool {
    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    let Ok(entries) = fs::read_dir(&vaults_dir) else {
        return true;
    };
    let mut newest_ms: Option<i64> = None;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if active_gen == Some(name.as_str()) {
            continue;
        }
        if let Some((kind, ts_ms)) = vault_crypto::parse_generation_name(&name)
            && kind == "auto"
            && newest_ms.map(|n| ts_ms > n).unwrap_or(true)
        {
            newest_ms = Some(ts_ms);
        }
    }
    match newest_ms {
        Some(ts_ms) => {
            let now_ms = chrono::Utc::now().timestamp_millis();
            (now_ms - ts_ms) >= 12 * 60 * 60 * 1000
        }
        None => true,
    }
}

fn latest_snapshot_timestamp(vault_dir: &Path, active_gen: Option<&str>) -> Option<String> {
    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    let entries = fs::read_dir(&vaults_dir).ok()?;
    let mut newest_ms: Option<i64> = None;
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if active_gen == Some(name.as_str()) {
            continue;
        }
        if let Some((_kind, ts_ms)) = vault_crypto::parse_generation_name(&name)
            && entry.path().join(GEN_DB_FILE).is_file()
            && newest_ms.map(|n| ts_ms > n).unwrap_or(true)
        {
            newest_ms = Some(ts_ms);
        }
    }
    newest_ms
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

fn create_snapshot_from_conn(
    vault_dir: &Path,
    active_gen: &str,
    src_conn: &Connection,
    vmk: &LockedKey,
    subkeys: Option<&GenerationSubkeys>,
    tag: &str,
    exclusive: bool,
) -> AppResult<BackupSnapshotInfo> {
    let kind = match tag {
        "auto" => "auto",
        "pre_restore" => "pre_restore",
        "pre_import" => "pre_import",
        _ => "manual",
    };

    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    fs::create_dir_all(&vaults_dir)?;

    let gen_name = vault_crypto::new_generation_name(kind);
    let staging = TempDir::new_in(&vaults_dir)?;
    let staging_db = staging.path().join(GEN_DB_FILE);

    let snap_key = LockedKey::random();
    vault_crypto::copy_to_encrypted_file_ex(
        src_conn,
        &staging_db,
        snap_key.as_bytes(),
        exclusive,
        true,
    )?;

    // Generate authenticated `retained_blobs.gbin` from the exact copied snapshot DB!
    {
        let snap_ro =
            vault_crypto::open_encrypted_connection(&staging_db, snap_key.as_bytes(), true)?;
        write_retained_blobs_manifest(
            &snap_ro,
            vmk,
            &gen_name,
            &staging.path().join(GEN_RETAINED_BLOBS_FILE),
        )?;
    }

    let size_bytes = fs::metadata(&staging_db)?.len();
    let sha = security::sha256_file(&staging_db)?;

    let wrapped_key = vault_crypto::wrap_generation_key(vmk, &gen_name, &snap_key)?;
    vault_crypto::atomic_write_file(&staging.path().join(GEN_KEY_FILE), wrapped_key.as_bytes())?;
    if let Some(sub) = subkeys {
        let wrapped_sub = vault_crypto::wrap_generation_subkeys(vmk, &gen_name, sub)?;
        vault_crypto::atomic_write_file(
            &staging.path().join(GEN_SUBKEYS_FILE),
            wrapped_sub.as_bytes(),
        )?;
    }
    vault_crypto::atomic_write_file(&staging.path().join(GEN_SHA_FILE), sha.as_bytes())?;

    let final_dir = vaults_dir.join(&gen_name);
    let staging_path = staging.keep();
    if let Err(e) = vault_crypto::rename_dir_with_retry(&staging_path, &final_dir) {
        let _ = fs::remove_dir_all(&staging_path);
        return Err(e);
    }

    let _ = prune_old_snapshots(&vaults_dir, Some(active_gen));

    Ok(BackupSnapshotInfo {
        filename: gen_name,
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        size_bytes,
        sha256: sha,
        verified: true,
        kind: kind.to_string(),
    })
}

pub fn create_atomic_snapshot(
    db: &Database,
    vmk: &LockedKey,
    subkeys: Option<&GenerationSubkeys>,
    tag: &str,
) -> AppResult<BackupSnapshotInfo> {
    create_snapshot_from_conn(&db.vault_dir, &db.gen_name, &db.conn, vmk, subkeys, tag, true)
}

pub fn create_atomic_snapshot_detached(
    vault_dir: &Path,
    active_gen: &str,
    src_db_path: &Path,
    src_key: &LockedKey,
    vmk: &LockedKey,
    subkeys: Option<&GenerationSubkeys>,
    tag: &str,
) -> AppResult<BackupSnapshotInfo> {
    let src_conn = vault_crypto::open_encrypted_connection(src_db_path, src_key.as_bytes(), true)?;
    create_snapshot_from_conn(vault_dir, active_gen, &src_conn, vmk, subkeys, tag, false)
}

pub fn list_snapshots_ex(
    vault_dir: &Path,
    active_gen: Option<&str>,
    verify_hashes: bool,
) -> AppResult<Vec<BackupSnapshotInfo>> {
    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    if !vaults_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut items: Vec<(i64, BackupSnapshotInfo)> = Vec::new();
    for entry in fs::read_dir(&vaults_dir)?.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if active_gen == Some(name.as_str()) {
            continue;
        }
        let Some((kind, ts_ms)) = vault_crypto::parse_generation_name(&name) else {
            continue;
        };
        let kind_owned = kind.to_string();
        let gen_dir = entry.path();
        let db_path = gen_dir.join(GEN_DB_FILE);
        let Ok(meta) = fs::metadata(&db_path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size_bytes = meta.len();
        let sha_path = gen_dir.join(GEN_SHA_FILE);
        let sidecar_sha = fs::read_to_string(&sha_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| s.len() == 64);

        let (sha256, verified) = if verify_hashes {
            match security::sha256_file(&db_path) {
                Ok(actual_sha) => {
                    let ok = match sidecar_sha {
                        Some(expected) => expected.eq_ignore_ascii_case(&actual_sha),
                        None => kind_owned == "live" && gen_dir.join(GEN_KEY_FILE).is_file(),
                    };
                    (actual_sha, ok)
                }
                Err(_) => continue,
            }
        } else {
            match sidecar_sha {
                Some(expected) => (expected, gen_dir.join(GEN_KEY_FILE).is_file()),
                None => (
                    String::new(),
                    kind_owned == "live" && gen_dir.join(GEN_KEY_FILE).is_file(),
                ),
            }
        };

        let created_at = chrono::DateTime::from_timestamp_millis(ts_ms)
            .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_default();

        items.push((
            ts_ms,
            BackupSnapshotInfo {
                filename: name,
                created_at,
                size_bytes,
                sha256,
                verified,
                kind: kind_owned,
            },
        ));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.filename.cmp(&a.1.filename)));
    Ok(items.into_iter().map(|(_, info)| info).collect())
}

pub fn list_snapshots(
    vault_dir: &Path,
    active_gen: Option<&str>,
) -> AppResult<Vec<BackupSnapshotInfo>> {
    list_snapshots_ex(vault_dir, active_gen, false)
}

fn prune_old_snapshots(vaults_dir: &Path, active_gen: Option<&str>) -> AppResult<()> {
    let mut by_kind: HashMap<&'static str, Vec<(i64, String)>> = HashMap::new();
    for entry in fs::read_dir(vaults_dir)?.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        if active_gen == Some(name.as_str()) {
            continue;
        }
        if let Some((kind, ts_ms)) = vault_crypto::parse_generation_name(&name) {
            let bucket = match kind {
                "auto" => "auto",
                "manual" => "manual",
                "pre_restore" => "pre_restore",
                "pre_import" => "pre_import",
                "live" => "live",
                _ => continue,
            };
            by_kind.entry(bucket).or_default().push((ts_ms, name));
        }
    }
    let caps = [
        ("auto", MAX_RETAINED_AUTO_SNAPSHOTS),
        ("manual", MAX_RETAINED_MANUAL_SNAPSHOTS),
        ("pre_restore", MAX_RETAINED_PRE_SNAPSHOTS),
        ("pre_import", MAX_RETAINED_PRE_SNAPSHOTS),
        ("live", MAX_RETAINED_INACTIVE_LIVE),
    ];
    for (bucket, max_keep) in caps {
        if let Some(mut list) = by_kind.remove(bucket) {
            list.sort_by_key(|a| std::cmp::Reverse(a.0));
            for (_ts, old_name) in list.into_iter().skip(max_keep) {
                let _ = fs::remove_dir_all(vaults_dir.join(old_name));
            }
        }
    }
    Ok(())
}

// ---------- Vault Health & Storage Breakdown ----------

fn sum_thumb_cache_bytes(vault_dir: &Path) -> u64 {
    let root = vault_dir.join(blob_store::THUMBS_DIR_NAME);
    let Ok(shards) = fs::read_dir(&root) else {
        return 0;
    };
    let mut total = 0u64;
    for s in shards.flatten() {
        if let Ok(files) = fs::read_dir(s.path()) {
            for f in files.flatten() {
                if let Ok(m) = f.metadata()
                    && m.is_file()
                {
                    total = total.saturating_add(m.len());
                }
            }
        }
    }
    total
}

pub fn verify_vault_health_conn(
    conn: &Connection,
    vault_dir: &Path,
    gen_name: &str,
    db_path: &Path,
    vmk: Option<&LockedKey>,
) -> AppResult<VaultHealthReport> {
    let mut integrity_rows = Vec::new();
    {
        let mut stmt = conn.prepare("PRAGMA integrity_check")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        for r in rows {
            integrity_rows.push(r?);
        }
    }
    let integrity_ok = integrity_rows.len() == 1 && integrity_rows[0].eq_ignore_ascii_case("ok");
    let integrity_details = integrity_rows.join("; ");

    let mut fk_violations: usize = 0;
    {
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let mut rows = stmt.query([])?;
        while rows.next()?.is_some() {
            fk_violations += 1;
        }
    }

    let db_size_bytes = fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_size_bytes = fs::metadata(PathBuf::from(wal_os))
        .map(|m| m.len())
        .unwrap_or(0);

    let (total_spaces, total_objects, total_blocks, total_links, total_file_assets, active_blob_i64): (
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
    ) = conn
        .prepare_cached(
            "SELECT
                (SELECT COUNT(*) FROM spaces),
                (SELECT COUNT(*) FROM objects WHERE deleted_at IS NULL),
                (SELECT COUNT(*) FROM blocks),
                (SELECT COUNT(*) FROM object_links),
                (SELECT COUNT(*) FROM file_assets),
                COALESCE((
                    SELECT SUM(b.disk_len) FROM blobs b
                    WHERE b.state = 'ready'
                      AND EXISTS (SELECT 1 FROM file_assets a WHERE a.blob_id = b.blob_id)
                ), 0)",
        )?
        .query_row([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?;

    let active_blob_bytes = active_blob_i64.max(0) as u64;
    let mut snapshot_only_blob_bytes = 0u64;
    if let Some(v) = vmk
        && let Ok(retained) = collect_snapshot_retained_blobs(vault_dir, Some(gen_name), v)
        && !retained.is_empty()
    {
        let live_blobs: HashSet<String> = {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT a.blob_id
                 FROM file_assets a
                 JOIN blobs b ON b.blob_id = a.blob_id
                 WHERE b.state = 'ready'",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            rows.flatten().collect()
        };
        for bid in retained {
            if !live_blobs.contains(&bid)
                && let Ok(p) = blob_store::gblob_path(vault_dir, &bid)
                && let Ok(m) = fs::metadata(&p)
            {
                snapshot_only_blob_bytes = snapshot_only_blob_bytes.saturating_add(m.len());
            }
        }
    }

    let thumb_cache_bytes = sum_thumb_cache_bytes(vault_dir);
    let media_size_bytes = active_blob_bytes.saturating_add(snapshot_only_blob_bytes);
    let last_backup_at = latest_snapshot_timestamp(vault_dir, Some(gen_name));

    Ok(VaultHealthReport {
        integrity_ok,
        integrity_details,
        foreign_keys_ok: fk_violations == 0,
        db_size_bytes,
        wal_size_bytes,
        media_size_bytes,
        active_blob_bytes,
        snapshot_only_blob_bytes,
        thumb_cache_bytes,
        total_file_assets,
        total_spaces,
        total_objects,
        total_blocks,
        total_links,
        vault_directory: vault_dir.to_string_lossy().to_string(),
        last_backup_at,
    })
}

pub fn verify_vault_health(db: &Database, vmk: Option<&LockedKey>) -> AppResult<VaultHealthReport> {
    verify_vault_health_conn(&db.conn, &db.vault_dir, &db.gen_name, &db.db_path, vmk)
}

pub fn verify_vault_health_detached(
    vault_dir: &Path,
    gen_name: &str,
    db_path: &Path,
    gen_key: &LockedKey,
    vmk: Option<&LockedKey>,
) -> AppResult<VaultHealthReport> {
    let conn = vault_crypto::open_encrypted_connection(db_path, gen_key.as_bytes(), true)?;
    verify_vault_health_conn(&conn, vault_dir, gen_name, db_path, vmk)
}

// ---------- Snapshot Restore & Live Generation Builder ----------

pub fn restore_snapshot_generation(
    vault_dir: &Path,
    active_db: Option<&Database>,
    vmk: &LockedKey,
    current_subkeys: &GenerationSubkeys,
    gen_name: &str,
) -> AppResult<(String, LockedKey, Option<GenerationSubkeys>)> {
    if vault_crypto::parse_generation_name(gen_name).is_none() {
        return Err(AppError::Validation("Invalid snapshot generation name".into()));
    }
    if let Some(db) = active_db
        && db.gen_name == gen_name
    {
        return Err(AppError::Validation("この世代は現在使用中です。".into()));
    }

    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    let snap_dir = vaults_dir.join(gen_name);
    let snap_db = snap_dir.join(GEN_DB_FILE);
    let snap_key_path = snap_dir.join(GEN_KEY_FILE);
    if !snap_db.is_file() || !snap_key_path.is_file() {
        return Err(AppError::NotFound("snapshot generation".into()));
    }

    let sha_path = snap_dir.join(GEN_SHA_FILE);
    if sha_path.is_file() {
        let expected = fs::read_to_string(&sha_path)?;
        let actual = security::sha256_file(&snap_db)?;
        if !expected.trim().eq_ignore_ascii_case(&actual) {
            return Err(AppError::Integrity(
                "Snapshot checksum mismatch — file may have been tampered with or corrupted".into(),
            ));
        }
    }

    let wrapped_snap_key = fs::read_to_string(&snap_key_path)?;
    let snap_key = vault_crypto::unwrap_generation_key(vmk, gen_name, &wrapped_snap_key)?;
    let snap_subkeys = {
        let sub_path = snap_dir.join(GEN_SUBKEYS_FILE);
        if sub_path.is_file() {
            let tok = fs::read_to_string(&sub_path)?;
            Some(vault_crypto::unwrap_generation_subkeys(vmk, gen_name, &tok)?)
        } else {
            None
        }
    };
    let effective_subkeys = snap_subkeys.as_ref().unwrap_or(current_subkeys);

    let mut wal_os = snap_db.as_os_str().to_os_string();
    wal_os.push("-wal");
    let has_wal = PathBuf::from(&wal_os).is_file();
    let _wal_recovery_dir: Option<TempDir>;
    let src_conn = if has_wal {
        let tmp = TempDir::new_in(&vaults_dir)?;
        let tmp_db = tmp.path().join(GEN_DB_FILE);
        fs::copy(&snap_db, &tmp_db)?;
        let mut dst_wal = tmp_db.as_os_str().to_os_string();
        dst_wal.push("-wal");
        let _ = fs::copy(PathBuf::from(&wal_os), PathBuf::from(dst_wal));
        let conn = vault_crypto::open_encrypted_connection(&tmp_db, snap_key.as_bytes(), false)?;
        _wal_recovery_dir = Some(tmp);
        conn
    } else {
        _wal_recovery_dir = None;
        vault_crypto::open_encrypted_connection(&snap_db, snap_key.as_bytes(), true)?
    };
    vault_crypto::verify_sqlite_integrity(&src_conn)?;

    // Verify all `'ready'` blobs referenced in the snapshot still exist on disk before switching!
    {
        let mut stmt = src_conn
            .prepare("SELECT blob_id, byte_len, suite_id FROM blobs WHERE state = 'ready'")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, i64>(2)? as u8,
            ))
        })?;
        for row in rows {
            let (bid, blen, suite) = row?;
            blob_store::quick_verify_existing_gblob(vault_dir, &bid, blen, suite)?;
        }
    }

    if let Some(db) = active_db {
        create_atomic_snapshot(db, vmk, Some(current_subkeys), "pre_restore")?;
    }

    let (new_gen, new_key) =
        build_and_activate_live_from_conn(vault_dir, vmk, effective_subkeys, &src_conn)?;
    Ok((new_gen, new_key, snap_subkeys))
}

pub fn build_and_activate_live_from_conn(
    vault_dir: &Path,
    vmk: &LockedKey,
    subkeys: &GenerationSubkeys,
    src_conn: &Connection,
) -> AppResult<(String, LockedKey)> {
    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    fs::create_dir_all(&vaults_dir)?;

    let new_gen = vault_crypto::new_generation_name("live");
    let new_key = LockedKey::random();
    let staging = TempDir::new_in(&vaults_dir)?;
    let staging_db = staging.path().join(GEN_DB_FILE);

    vault_crypto::copy_to_encrypted_file_ex(src_conn, &staging_db, new_key.as_bytes(), true, false)?;

    {
        let db = Database::open_encrypted(
            vault_dir,
            &staging_db,
            new_gen.clone(),
            new_key.clone(),
            subkeys.normal_att_root.clone(),
            Some(subkeys.conf_att_root.clone()),
            subkeys.logical_vault_id,
            Arc::new(HlcClock::new("0000000000000000")),
            false,
        )?;
        // Ensure store identity marker matches or register local `.store_id`
        let store_id = blob_store::ensure_store_initialized(vault_dir)?;
        db.conn.execute("DELETE FROM store_registry WHERE kind = 'local_primary'", [])?;
        db.register_store_id(&store_id)?;
        vault_crypto::verify_sqlite_integrity(&db.conn)?;
    }

    let wrapped = vault_crypto::wrap_generation_key(vmk, &new_gen, &new_key)?;
    let wrapped_sub = vault_crypto::wrap_generation_subkeys(vmk, &new_gen, subkeys)?;
    vault_crypto::atomic_write_file(&staging.path().join(GEN_KEY_FILE), wrapped.as_bytes())?;
    vault_crypto::atomic_write_file(&staging.path().join(GEN_SUBKEYS_FILE), wrapped_sub.as_bytes())?;

    let final_dir = vaults_dir.join(&new_gen);
    let staging_path = staging.keep();
    if let Err(e) = vault_crypto::rename_dir_with_retry(&staging_path, &final_dir) {
        let _ = fs::remove_dir_all(&staging_path);
        return Err(e);
    }

    vault_crypto::write_current_generation(vault_dir, &new_gen)?;
    let _ = prune_old_snapshots(&vaults_dir, Some(&new_gen));
    Ok((new_gen, new_key))
}

// ---------- `.gcap` v6 Portable Encrypted Streaming Backup (`GCAP0006`) ----------

struct ExportBlobRow {
    blob_id: String,
    space_id: String,
    protection: u8,
    byte_len: u64,
    disk_len: u64,
    wrapped_dek: String,
    key_ver: u32,
    content_hmac: [u8; 32],
}

fn export_encrypted_vault_from_conn(
    vault_dir: &Path,
    src_conn: &Connection,
    subkeys: &GenerationSubkeys,
    dest_path: &Path,
    passphrase: &str,
    exclusive: bool,
) -> AppResult<u64> {
    vault_crypto::validate_local_disk_path(dest_path)?;
    vault_crypto::reject_path_inside_vault(dest_path, vault_dir)?;
    security::validate_backup_passphrase_strength(passphrase)?;

    let staging = TempDir::new_in(vault_dir)?;
    let enc_tmp_db = staging.path().join("export_encrypted.db");
    let ephemeral_key = LockedKey::random();

    // 1. Online Backup into temporary ChaCha20-Poly1305 DB
    vault_crypto::copy_to_encrypted_file_ex(
        src_conn,
        &enc_tmp_db,
        ephemeral_key.as_bytes(),
        exclusive,
        false,
    )?;

    // 2. Purge transient staging/GC state & run SQLite `VACUUM` so freelist / deleted page slack is 0!
    let blobs_to_export: Vec<ExportBlobRow> = {
        let clean_conn =
            vault_crypto::open_encrypted_connection(&enc_tmp_db, ephemeral_key.as_bytes(), false)?;
        clean_conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 1)?;
        clean_conn.execute_batch(
            "
            DELETE FROM gc_candidates;
            DELETE FROM blobs WHERE state != 'ready';
            VACUUM;
            ",
        )?;
        clean_conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        vault_crypto::verify_sqlite_integrity(&clean_conn)?;

        let mut stmt = clean_conn.prepare(
            "SELECT blob_id, space_id, protection, byte_len, disk_len, wrapped_dek, key_ver, content_hmac
             FROM blobs
             WHERE state = 'ready'
             ORDER BY blob_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as u8,
                r.get::<_, i64>(3)? as u64,
                r.get::<_, i64>(4)? as u64,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)? as u32,
                r.get::<_, Vec<u8>>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (bid, sid, prot, blen, dlen, wdek, kver, hmac_vec) = row?;
            if hmac_vec.len() != 32 {
                return Err(AppError::Integrity(
                    "Corrupted content_hmac in blobs table".into(),
                ));
            }
            let mut hmac = [0u8; 32];
            hmac.copy_from_slice(&hmac_vec);
            out.push(ExportBlobRow {
                blob_id: bid,
                space_id: sid,
                protection: prot,
                byte_len: blen,
                disk_len: dlen,
                wrapped_dek: wdek,
                key_ver: kver,
                content_hmac: hmac,
            });
        }
        out
    };

    // Fail closed BEFORE creating destination file if any referenced blob is missing or wrong size!
    let mut total_blob_disk_bytes = 0u64;
    for b in &blobs_to_export {
        let exp_disk = blob_store::expected_disk_len(b.byte_len)?;
        if b.disk_len != exp_disk {
            return Err(AppError::Integrity(format!(
                "Blob {} recorded disk_len mismatch",
                b.blob_id
            )));
        }
        let p = blob_store::gblob_path(vault_dir, &b.blob_id)?;
        let actual_len = fs::metadata(&p)
            .map_err(|_| {
                AppError::Integrity(format!(
                    "バックアップ対象の添付ファイル（{}）が見つかりません。",
                    b.blob_id
                ))
            })?
            .len();
        if actual_len != b.disk_len {
            return Err(AppError::Integrity(format!(
                "添付ファイル（{}）のサイズが破損しています。",
                b.blob_id
            )));
        }
        total_blob_disk_bytes = total_blob_disk_bytes.saturating_add(b.disk_len);
    }

    let db_len = fs::metadata(&enc_tmp_db)?.len();
    let db_sha256 = security::sha256_file(&enc_tmp_db)?;

    let dest_parent = match dest_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    win_fs::check_volume_free_space(
        dest_parent,
        db_len.saturating_add(total_blob_disk_bytes),
        128 * 1024 * 1024,
    )?;

    let manifest = BackupBundleManifest {
        version: GCAP_MANIFEST_VERSION,
        created_at: crate::db::now_iso(),
        db_sha256: db_sha256.clone(),
        db_size: db_len,
        blob_count: blobs_to_export.len() as u64,
        total_blob_disk_bytes,
    };
    let manifest_bytes = serde_json::to_vec(&manifest)?;

    let tmp_out = NamedTempFile::new_in(dest_parent)?;
    let buffered_out = BufWriter::with_capacity(256 * 1024, tmp_out);
    let mut writer = security::GcapStreamWriter::new(buffered_out, passphrase)?;

    // Write subkey header block
    writer.write_all_encrypted(&subkeys.logical_vault_id)?;
    writer.write_all_encrypted(ephemeral_key.as_bytes())?;
    writer.write_all_encrypted(subkeys.conf_dek.as_bytes())?;
    writer.write_all_encrypted(subkeys.normal_att_root.as_bytes())?;
    writer.write_all_encrypted(subkeys.conf_att_root.as_bytes())?;

    writer.write_all_encrypted(&(manifest_bytes.len() as u32).to_be_bytes())?;
    writer.write_all_encrypted(&manifest_bytes)?;
    writer.write_all_encrypted(&db_len.to_be_bytes())?;

    let mut bundle_hasher = Sha256::new();
    bundle_hasher.update(&manifest_bytes);
    bundle_hasher.update(db_sha256.as_bytes());

    {
        let mut db_file = File::open(&enc_tmp_db)?;
        let mut io_buf = [0u8; 64 * 1024];
        loop {
            let n = db_file.read(&mut io_buf)?;
            if n == 0 {
                break;
            }
            writer.write_all_encrypted(&io_buf[..n])?;
        }
    }
    drop(staging);

    let blobs_root = vault_dir.join(blob_store::BLOBS_DIR_NAME);
    let mut io_buf = [0u8; 64 * 1024];

    // Authenticate every `.gblob` chunk & content_hmac AND stream verified `.gblob` ciphertext without re-encrypting!
    for b in &blobs_to_export {
        let root_key = if b.protection == 1 {
            &subkeys.conf_att_root
        } else {
            &subkeys.normal_att_root
        };
        let domain = DomainAttachmentKeys::derive(
            root_key,
            &subkeys.logical_vault_id,
            &b.space_id,
            b.protection,
        );
        let dek = domain.unwrap_dek(&b.blob_id, b.key_ver, &b.wrapped_dek)?;
        blob_store::stream_decrypt_verified_blob(
            vault_dir,
            &domain,
            &b.blob_id,
            &dek,
            b.byte_len,
            &b.content_hmac,
            None,
            std::io::sink(),
        )?;

        writer.write_all_encrypted(b.blob_id.as_bytes())?;
        writer.write_all_encrypted(&b.disk_len.to_be_bytes())?;

        let gpath = blob_store::gblob_path(vault_dir, &b.blob_id)?;
        let mut gfile = win_fs::open_internal_file_verified(&blobs_root, &gpath)?;
        let mut blob_sha = Sha256::new();
        let mut copied = 0u64;
        loop {
            let n = gfile.read(&mut io_buf)?;
            if n == 0 {
                break;
            }
            blob_sha.update(&io_buf[..n]);
            writer.write_all_encrypted(&io_buf[..n])?;
            copied += n as u64;
        }
        if copied != b.disk_len {
            return Err(AppError::Integrity(
                "Blob file size changed during backup export".into(),
            ));
        }
        bundle_hasher.update(b.blob_id.as_bytes());
        bundle_hasher.update(blob_sha.finalize());
    }

    let trailing_digest: [u8; 32] = bundle_hasher.finalize().into();
    writer.write_all_encrypted(&trailing_digest)?;

    let (mut buffered_out, total_written) = writer.finish()?;
    buffered_out.flush()?;
    let tmp_file = buffered_out
        .into_inner()
        .map_err(|e| AppError::Io(format!("Flush backup file failed: {}", e.error())))?;
    tmp_file.as_file().sync_all()?;
    tmp_file
        .persist(dest_path)
        .map_err(|e| AppError::Io(format!("Atomic backup persist failed: {}", e.error)))?;
    Ok(total_written)
}

pub fn export_encrypted_vault(
    db: &Database,
    conf_dek: &[u8; 32],
    dest_path: &Path,
    passphrase: &str,
) -> AppResult<u64> {
    let subkeys = GenerationSubkeys {
        logical_vault_id: db.logical_vault_id,
        conf_dek: LockedKey::from_slice(conf_dek)?,
        normal_att_root: db.normal_att_root.clone(),
        conf_att_root: db.conf_att_root.clone().ok_or(AppError::VaultLocked)?,
    };
    export_encrypted_vault_from_conn(
        &db.vault_dir,
        &db.conn,
        &subkeys,
        dest_path,
        passphrase,
        true,
    )
}

pub fn export_encrypted_vault_detached(
    vault_dir: &Path,
    src_db_path: &Path,
    src_key: &LockedKey,
    subkeys: &GenerationSubkeys,
    dest_path: &Path,
    passphrase: &str,
) -> AppResult<u64> {
    let src_conn = vault_crypto::open_encrypted_connection(src_db_path, src_key.as_bytes(), true)?;
    export_encrypted_vault_from_conn(vault_dir, &src_conn, subkeys, dest_path, passphrase, false)
}

pub fn stage_decrypted_gcap(
    vault_dir: &Path,
    src_path: &Path,
    passphrase: &str,
) -> AppResult<StagedGcapImport> {
    vault_crypto::validate_local_disk_path(src_path)?;
    let file = File::open(src_path)?;
    let mut reader =
        security::GcapStreamReader::new(BufReader::with_capacity(256 * 1024, file), passphrase)?;

    let mut logical_vault_id = [0u8; 16];
    reader.read_exact_decrypted(&mut logical_vault_id)?;

    let mut key_buf = Zeroizing::new([0u8; 32]);
    reader.read_exact_decrypted(&mut *key_buf)?;
    let ephemeral_key = LockedKey::from_slice(&*key_buf)?;

    reader.read_exact_decrypted(&mut *key_buf)?;
    let backup_conf_dek = LockedKey::from_slice(&*key_buf)?;

    reader.read_exact_decrypted(&mut *key_buf)?;
    let backup_normal_att_root = LockedKey::from_slice(&*key_buf)?;

    reader.read_exact_decrypted(&mut *key_buf)?;
    let backup_conf_att_root = LockedKey::from_slice(&*key_buf)?;

    let mut mlen_buf = [0u8; 4];
    reader.read_exact_decrypted(&mut mlen_buf)?;
    let manifest_len = u32::from_be_bytes(mlen_buf) as usize;
    if manifest_len == 0 || manifest_len > 1024 * 1024 {
        return Err(AppError::Integrity("Invalid backup manifest length".into()));
    }
    let mut manifest_bytes = vec![0u8; manifest_len];
    reader.read_exact_decrypted(&mut manifest_bytes)?;
    let manifest: BackupBundleManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| AppError::Integrity(format!("Invalid backup manifest JSON: {e}")))?;
    if manifest.version != GCAP_MANIFEST_VERSION {
        return Err(AppError::Integrity(format!(
            "Unsupported backup manifest version: {} (expected v{})",
            manifest.version, GCAP_MANIFEST_VERSION
        )));
    }
    if manifest.db_size > MAX_GCAP_DB_BYTES {
        return Err(AppError::Integrity(
            "Backup DB exceeds 16 GiB safety cap".into(),
        ));
    }
    if manifest.blob_count > MAX_GCAP_BLOBS {
        return Err(AppError::Integrity(
            "Backup blob count exceeds 1,000,000 safety cap".into(),
        ));
    }

    win_fs::check_volume_free_space(
        vault_dir,
        manifest
            .db_size
            .saturating_add(manifest.total_blob_disk_bytes),
        512 * 1024 * 1024,
    )?;

    let mut dlen_buf = [0u8; 8];
    reader.read_exact_decrypted(&mut dlen_buf)?;
    let db_len = u64::from_be_bytes(dlen_buf);
    if db_len != manifest.db_size {
        return Err(AppError::Integrity(
            "Backup DB size mismatch with manifest".into(),
        ));
    }

    let mut bundle_hasher = Sha256::new();
    bundle_hasher.update(&manifest_bytes);

    let staging = TempDir::new_in(vault_dir)?;
    let staged_db = staging.path().join("import_vault.db");
    {
        let mut out_db = BufWriter::with_capacity(256 * 1024, File::create(&staged_db)?);
        let mut hasher = Sha256::new();
        let mut remaining = db_len;
        let mut io_buf = [0u8; 64 * 1024];
        while remaining > 0 {
            let take = (remaining as usize).min(io_buf.len());
            reader.read_exact_decrypted(&mut io_buf[..take])?;
            hasher.update(&io_buf[..take]);
            out_db.write_all(&io_buf[..take])?;
            remaining -= take as u64;
        }
        out_db.flush()?;
        let actual_sha = security::bytes_to_hex(&hasher.finalize());
        if !actual_sha.eq_ignore_ascii_case(&manifest.db_sha256) {
            return Err(AppError::Integrity("Backup DB SHA-256 mismatch".into()));
        }
        bundle_hasher.update(actual_sha.as_bytes());
    }

    let staged_blobs_root = staging.path().to_path_buf();
    let _ = blob_store::ensure_store_initialized(&staged_blobs_root)?;
    let max_single_gblob_disk = blob_store::expected_disk_len(blob_store::MAX_BLOB_BYTES)?;

    let mut staged_blob_ids = Vec::with_capacity(manifest.blob_count.min(4096) as usize);
    let mut seen_ids = HashSet::with_capacity(manifest.blob_count.min(4096) as usize);
    let mut io_buf = [0u8; 64 * 1024];

    for _ in 0..manifest.blob_count {
        let mut id_ascii = [0u8; 32];
        reader.read_exact_decrypted(&mut id_ascii)?;
        let blob_id_hex = std::str::from_utf8(&id_ascii)
            .map_err(|_| AppError::Integrity("Invalid UTF-8 in backup blob_id".into()))?
            .to_string();
        let _ = parse_hex_id_128(&blob_id_hex)?;
        if !seen_ids.insert(blob_id_hex.clone()) {
            return Err(AppError::Integrity(
                "Duplicate blob_id in .gcap v6 archive".into(),
            ));
        }

        let mut blen_buf = [0u8; 8];
        reader.read_exact_decrypted(&mut blen_buf)?;
        let disk_len = u64::from_be_bytes(blen_buf);
        if disk_len < (blob_store::GCBLOB_HEADER_LEN + blob_store::AEAD_TAG_BYTES) as u64
            || disk_len > max_single_gblob_disk
        {
            return Err(AppError::Integrity(
                "Backup blob disk_len out of valid GCBLOB02 bounds".into(),
            ));
        }

        let dest_gblob = blob_store::gblob_path(&staged_blobs_root, &blob_id_hex)?;
        let stg_dir = staged_blobs_root.join(blob_store::STAGING_DIR_NAME);
        let (mut stg_file, stg_path) = win_fs::create_exclusive_staging_file(&stg_dir, ".imp")?;
        let mut blob_sha = Sha256::new();
        let mut rem = disk_len;
        while rem > 0 {
            let take = (rem as usize).min(io_buf.len());
            if let Err(e) = reader.read_exact_decrypted(&mut io_buf[..take]) {
                drop(stg_file);
                let _ = fs::remove_file(&stg_path);
                return Err(e);
            }
            blob_sha.update(&io_buf[..take]);
            stg_file.write_all(&io_buf[..take])?;
            rem -= take as u64;
        }
        let published = win_fs::atomic_publish_no_overwrite(&stg_file, &dest_gblob)?;
        drop(stg_file);
        if !published {
            let _ = fs::remove_file(&stg_path);
            return Err(AppError::Integrity("Staged blob collision".into()));
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Some(p) = dest_gblob.parent() {
                fs::create_dir_all(p)?;
            }
            fs::rename(&stg_path, &dest_gblob)?;
        }

        bundle_hasher.update(blob_id_hex.as_bytes());
        bundle_hasher.update(blob_sha.finalize());
        staged_blob_ids.push(blob_id_hex);
    }

    let mut expected_digest = [0u8; 32];
    reader.read_exact_decrypted(&mut expected_digest)?;
    let actual_digest: [u8; 32] = bundle_hasher.finalize().into();
    if actual_digest != expected_digest {
        return Err(AppError::Integrity(
            "Backup bundle trailing digest mismatch".into(),
        ));
    }
    reader.finish_eof()?;

    // Verify DB schema, structural integrity, FKs, and exact 1:1 set equality + DEK unwrap + GCBLOB02 auth!
    {
        let src_conn =
            vault_crypto::open_encrypted_connection(&staged_db, ephemeral_key.as_bytes(), true)?;
        let uver: i64 = src_conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if !(2..=crate::db::CURRENT_SCHEMA_VERSION).contains(&uver) {
            return Err(AppError::Integrity(format!(
                "Unsupported backup DB schema version: {uver}"
            )));
        }
        vault_crypto::verify_sqlite_integrity(&src_conn)?;

        let mut db_blob_set = HashSet::with_capacity(staged_blob_ids.len());
        let mut stmt = src_conn.prepare(
            "SELECT blob_id, space_id, protection, byte_len, disk_len, suite_id, wrapped_dek, key_ver, content_hmac
             FROM blobs
             WHERE state = 'ready'",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? as u8,
                r.get::<_, i64>(3)? as u64,
                r.get::<_, i64>(4)? as u64,
                r.get::<_, i64>(5)? as u8,
                r.get::<_, String>(6)?,
                r.get::<_, i64>(7)? as u32,
                r.get::<_, Vec<u8>>(8)?,
            ))
        })?;
        for row in rows {
            let (bid, sid, prot, blen, dlen, suite, wdek, kver, hmac_vec) = row?;
            if !seen_ids.contains(&bid) || hmac_vec.len() != 32 {
                return Err(AppError::Integrity(format!(
                    "Archive is missing blob {bid} referenced by database"
                )));
            }
            if dlen != blob_store::expected_disk_len(blen)? {
                return Err(AppError::Integrity("DB blob disk_len mismatch".into()));
            }
            let root = if prot == 1 {
                &backup_conf_att_root
            } else {
                &backup_normal_att_root
            };
            let dom = DomainAttachmentKeys::derive(root, &logical_vault_id, &sid, prot);
            let dek = dom.unwrap_dek(&bid, kver, &wdek)?;
            let mut hmac = [0u8; 32];
            hmac.copy_from_slice(&hmac_vec);
            blob_store::quick_verify_existing_gblob(&staged_blobs_root, &bid, blen, suite)?;
            blob_store::stream_decrypt_verified_blob(
                &staged_blobs_root,
                &dom,
                &bid,
                &dek,
                blen,
                &hmac,
                None,
                std::io::sink(),
            )?;
            db_blob_set.insert(bid);
        }
        if db_blob_set.len() != seen_ids.len() {
            return Err(AppError::Integrity(
                "Archive contains unreferenced orphan blobs not present in DB".into(),
            ));
        }
    }

    Ok(StagedGcapImport {
        _staging: staging,
        staged_db,
        staged_blobs_root,
        staged_blob_ids,
        ephemeral_key,
        subkeys: GenerationSubkeys {
            logical_vault_id,
            conf_dek: backup_conf_dek,
            normal_att_root: backup_normal_att_root,
            conf_att_root: backup_conf_att_root,
        },
    })
}

pub fn activate_staged_gcap(
    vault_dir: &Path,
    active_db: Option<&Database>,
    vmk: &LockedKey,
    current_subkeys: Option<&GenerationSubkeys>,
    staged: StagedGcapImport,
) -> AppResult<(String, LockedKey, GenerationSubkeys)> {
    let src_conn = vault_crypto::open_encrypted_connection(
        &staged.staged_db,
        staged.ephemeral_key.as_bytes(),
        true,
    )?;

    if let Some(db) = active_db {
        create_atomic_snapshot(db, vmk, current_subkeys, "pre_import")?;
    }

    let _ = blob_store::ensure_store_initialized(vault_dir)?;
    for bid in &staged.staged_blob_ids {
        let src_blob = blob_store::gblob_path(&staged.staged_blobs_root, bid)?;
        let dst_blob = blob_store::gblob_path(vault_dir, bid)?;
        if dst_blob.is_file() {
            continue;
        }
        if let Some(parent) = dst_blob.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::rename(&src_blob, &dst_blob).is_err() {
            let bytes = fs::read(&src_blob)?;
            vault_crypto::atomic_write_file(&dst_blob, &bytes)?;
        }
    }

    let (new_gen, new_key) =
        build_and_activate_live_from_conn(vault_dir, vmk, &staged.subkeys, &src_conn)?;
    Ok((new_gen, new_key, staged.subkeys))
}

pub fn import_encrypted_vault_to_generation(
    vault_dir: &Path,
    active_db: Option<&Database>,
    vmk: &LockedKey,
    current_subkeys: Option<&GenerationSubkeys>,
    src_path: &Path,
    passphrase: &str,
) -> AppResult<(String, LockedKey, GenerationSubkeys)> {
    let staged = stage_decrypted_gcap(vault_dir, src_path, passphrase)?;
    activate_staged_gcap(vault_dir, active_db, vmk, current_subkeys, staged)
}

// ---------- Markdown + JSON Space Export & Import (v2) ----------

pub fn export_markdown_bundle(
    db: &Database,
    space_id: &str,
    dest_dir: &Path,
    dek: Option<&[u8; 32]>,
    include_attachments: bool,
) -> AppResult<usize> {
    vault_crypto::validate_local_disk_path(dest_dir)?;
    vault_crypto::reject_path_inside_vault(dest_dir, &db.vault_dir)?;
    fs::create_dir_all(dest_dir)?;
    let export_att_dir = dest_dir.join("attachments");
    let supports_ads = if include_attachments {
        win_fs::volume_supports_named_streams(dest_dir).unwrap_or(false)
    } else {
        false
    };

    let mut all_objects = Vec::new();
    let page_size = 500i64;
    let mut offset = 0i64;
    loop {
        let page = db.list_objects(
            ListObjectsFilter {
                space_id: space_id.to_string(),
                type_id: None,
                tag_id: None,
                collection_id: None,
                search: None,
                pinned_only: None,
                confidential_only: None,
                include_deleted: Some(false),
                sort_by: Some("updated_at".into()),
                sort_dir: Some("desc".into()),
                limit: Some(page_size),
                offset: Some(offset),
            },
            dek,
        )?;
        let count = page.len() as i64;
        all_objects.extend(page);
        if count < page_size {
            break;
        }
        offset += page_size;
    }

    let object_types = db.list_object_types(space_id)?;
    let tags = db.list_tags(space_id)?;
    let collections = db.list_collections(space_id)?;
    let tag_map: HashMap<String, String> =
        tags.iter().map(|t| (t.id.clone(), t.name.clone())).collect();
    let col_map: HashMap<String, String> = collections
        .iter()
        .map(|c| (c.id.clone(), c.name.clone()))
        .collect();

    let mut copied_assets: HashMap<String, (String, String)> = HashMap::new();
    let mut export_single_asset = |asset_id: &str| -> AppResult<Option<(String, Option<String>)>> {
        let Ok(access) =
            db.load_authorized_blob_by_asset_id(asset_id, space_id, dek.is_some(), true)
        else {
            return Ok(None);
        };
        if !include_attachments {
            return Ok(Some((access.summary.display_name, None)));
        }
        if let Some((orig_name, rel)) = copied_assets.get(asset_id) {
            return Ok(Some((orig_name.clone(), Some(rel.clone()))));
        }
        fs::create_dir_all(&export_att_dir)?;
        let short_aid: String = asset_id.chars().take(8).collect();
        let safe_disp = sanitize_filename_keep_ext(&access.summary.display_name);
        let rel_name = format!("{short_aid}_{safe_disp}");
        let out_path = export_att_dir.join(&rel_name);
        if !out_path.exists() {
            let (mut stg_file, stg_path) =
                win_fs::create_exclusive_staging_file(&export_att_dir, ".part")?;
            if let Err(e) = blob_store::stream_decrypt_verified_blob(
                &db.vault_dir,
                &access.domain,
                &access.blob_id_hex,
                &access.dek,
                access.byte_len,
                &access.content_hmac,
                None,
                &mut stg_file,
            ) {
                drop(stg_file);
                let _ = fs::remove_file(&stg_path);
                return Err(e);
            }
            let zone = OriginZone::from_i64(access.summary.origin_zone);
            if zone.requires_motw() && supports_ads {
                let _ = win_fs::write_and_verify_motw(&stg_path, zone);
            }
            let ok = win_fs::atomic_publish_no_overwrite(&stg_file, &out_path)?;
            drop(stg_file);
            if !ok {
                let _ = fs::remove_file(&stg_path);
            } else {
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = fs::rename(&stg_path, &out_path);
                }
            }
        }
        copied_assets.insert(
            asset_id.to_string(),
            (access.summary.display_name.clone(), rel_name.clone()),
        );
        Ok(Some((access.summary.display_name, Some(rel_name))))
    };

    let mut exported = 0usize;
    let mut created_type_dirs: HashSet<PathBuf> = HashSet::new();
    let mut json_objects: Vec<Value> = Vec::with_capacity(all_objects.len());
    let title_by_id: HashMap<&str, &str> = all_objects
        .iter()
        .map(|o| (o.id.as_str(), o.title.as_str()))
        .collect();

    for obj in &all_objects {
        // Skip locked confidential placeholders if DEK is unavailable
        if obj.is_confidential && dek.is_none() {
            continue;
        }
        let type_dir = dest_dir.join(sanitize_path_segment(&obj.type_name));
        if created_type_dirs.insert(type_dir.clone()) {
            fs::create_dir_all(&type_dir)?;
        }

        let blocks = db.load_blocks(&obj.id, dek)?;
        let mut media_refs: HashMap<String, String> = HashMap::new();

        let cover_info = if let Some(ref cover_id) = obj.cover_media_id {
            let res = export_single_asset(cover_id)?;
            if let Some((_, Some(ref rel))) = res {
                media_refs.insert(cover_id.clone(), rel.clone());
            }
            res
        } else {
            None
        };

        let primary_file_info = if let Some(pid) = obj
            .properties
            .get("primaryAssetId")
            .and_then(|v| v.as_str())
        {
            let res = export_single_asset(pid)?;
            if let Some((_, Some(ref rel))) = res {
                media_refs.insert(pid.to_string(), rel.clone());
            }
            res
        } else {
            None
        };

        let mut md = String::new();
        md.push_str("---\n");
        md.push_str(&format!("id: \"{}\"\n", obj.id));
        md.push_str(&format!("title: \"{}\"\n", escape_yaml_str(&obj.title)));
        if !obj.subtitle.is_empty() {
            md.push_str(&format!("subtitle: \"{}\"\n", escape_yaml_str(&obj.subtitle)));
        }
        md.push_str(&format!("type: \"{}\"\n", escape_yaml_str(&obj.type_name)));
        md.push_str(&format!("type_slug: \"{}\"\n", escape_yaml_str(&obj.type_slug)));
        if obj.pinned {
            md.push_str("pinned: true\n");
        }
        if let Some(ref d) = obj.daily_date {
            md.push_str(&format!("daily_date: \"{d}\"\n"));
        }
        let tag_names: Vec<String> = obj
            .tag_ids
            .iter()
            .filter_map(|tid| tag_map.get(tid).cloned())
            .collect();
        if !tag_names.is_empty() {
            let quoted: Vec<String> = tag_names
                .iter()
                .map(|t| format!("\"{}\"", escape_yaml_str(t)))
                .collect();
            md.push_str(&format!("tags: [{}]\n", quoted.join(", ")));
        }
        let col_names: Vec<String> = obj
            .collection_ids
            .iter()
            .filter_map(|cid| col_map.get(cid).cloned())
            .collect();
        if !col_names.is_empty() {
            let quoted: Vec<String> = col_names
                .iter()
                .map(|c| format!("\"{}\"", escape_yaml_str(c)))
                .collect();
            md.push_str(&format!("collections: [{}]\n", quoted.join(", ")));
        }
        if let Some((_, Some(ref rel))) = cover_info {
            md.push_str(&format!("cover_media: \"attachments/{rel}\"\n"));
        }
        if let Some(prop_map) = obj.properties.as_object() {
            let non_empty: Vec<(&String, &Value)> = prop_map
                .iter()
                .filter(|(k, v)| k.as_str() != "faviconDataUrl" && !v.is_null() && *v != "")
                .collect();
            if !non_empty.is_empty() {
                md.push_str("properties:\n");
                for (k, v) in non_empty {
                    md.push_str(&format!(
                        "  {k}: {}\n",
                        serde_json::to_string(v).unwrap_or_default()
                    ));
                }
            }
        }
        md.push_str(&format!("created_at: \"{}\"\n", obj.created_at));
        md.push_str(&format!("updated_at: \"{}\"\n", obj.updated_at));
        md.push_str("---\n\n");
        md.push_str(&format!("# {}\n\n", obj.title));
        if !obj.subtitle.is_empty() {
            md.push_str(&format!("> {}\n\n", obj.subtitle));
        }
        if let Some((ref orig_name, ref rel_opt)) = cover_info {
            if let Some(rel) = rel_opt {
                md.push_str(&format!("![cover](../attachments/{rel})\n\n"));
            } else {
                md.push_str(&format!("> 🖼 Cover reference: `{orig_name}`\n\n"));
            }
        }
        if let Some((ref orig_name, ref rel_opt)) = primary_file_info {
            if let Some(rel) = rel_opt {
                md.push_str(&format!("📎 Primary File: [{orig_name}](../attachments/{rel})\n\n"));
            } else {
                md.push_str(&format!("> 📎 Primary File reference: `{orig_name}`\n\n"));
            }
        }

        for b in &blocks {
            let txt = strip_mention_markup(&b.content);
            let indent = "  ".repeat(
                b.props
                    .get("indent")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    .min(4) as usize,
            );
            match b.block_type.as_str() {
                "heading1" => md.push_str(&format!("# {txt}\n\n")),
                "heading2" => md.push_str(&format!("## {txt}\n\n")),
                "heading3" => md.push_str(&format!("### {txt}\n\n")),
                "heading4" => md.push_str(&format!("#### {txt}\n\n")),
                "bullet" => md.push_str(&format!("{indent}- {txt}\n")),
                "numbered" => md.push_str(&format!("{indent}1. {txt}\n")),
                "todo" => {
                    let chk = b.props.get("checked").and_then(|v| v.as_bool()).unwrap_or(false);
                    md.push_str(&format!("{indent}- [{}] {txt}\n", if chk { "x" } else { " " }));
                }
                "quote" => md.push_str(&format!("> {txt}\n\n")),
                "callout" => md.push_str(&format!("> [!NOTE]\n> {txt}\n\n")),
                "code" => {
                    let lang = b.props.get("language").and_then(|v| v.as_str()).unwrap_or("");
                    md.push_str(&format!("```{lang}\n{}\n```\n\n", b.content));
                }
                "table" => {
                    if !txt.trim().is_empty() {
                        md.push_str(&format!("{txt}\n\n"));
                    }
                }
                "divider" => md.push_str("---\n\n"),
                "toggle" => {
                    md.push_str(&format!("<details><summary>{txt}</summary>\n\n"));
                    if let Some(d) = b.props.get("details").and_then(|v| v.as_str()) {
                        md.push_str(d);
                        md.push('\n');
                    }
                    md.push_str("\n</details>\n\n");
                }
                "image" | "attachment" => {
                    let aid_opt = b
                        .props
                        .get("assetId")
                        .and_then(|v| v.as_str())
                        .or_else(|| b.props.get("mediaId").and_then(|v| v.as_str()));
                    if let Some(aid) = aid_opt
                        && let Some((orig_name, rel_opt)) = export_single_asset(aid)?
                    {
                        let cap = b
                            .props
                            .get("caption")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(&orig_name);
                        if let Some(rel) = rel_opt {
                            media_refs.insert(aid.to_string(), rel.clone());
                            if b.block_type == "image" {
                                md.push_str(&format!("![{cap}](../attachments/{rel})\n\n"));
                            } else {
                                md.push_str(&format!("📎 [{cap}](../attachments/{rel})\n\n"));
                            }
                        } else {
                            md.push_str(&format!("> 📎 Attachment reference: `{orig_name}`\n\n"));
                        }
                    }
                }
                "object_ref" => {
                    if let Some(ref_id) = b.props.get("refObjectId").and_then(|v| v.as_str()) {
                        let ref_title = title_by_id.get(ref_id).copied().unwrap_or(ref_id);
                        md.push_str(&format!("[[{ref_title}]]\n\n"));
                    }
                }
                _ => {
                    if !txt.is_empty() {
                        md.push_str(&format!("{txt}\n\n"));
                    }
                }
            }
        }

        let short_id: String = obj
            .id
            .chars()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let fname = format!("{}_{}.md", sanitize_path_segment(&obj.title), short_id);
        fs::write(type_dir.join(fname), md)?;

        json_objects.push(json!({
            "object": obj,
            "blocks": blocks,
            "tagNames": tag_names,
            "collectionNames": col_names,
            "mediaRelPaths": media_refs,
        }));
        exported += 1;
    }

    let manifest_path = dest_dir.join("space_export.json");
    let writer = BufWriter::new(File::create(manifest_path)?);
    serde_json::to_writer_pretty(
        writer,
        &json!({
            "format": "gapacities_export",
            "version": 3,
            "includeAttachments": include_attachments,
            "exportedAt": crate::db::now_iso(),
            "objectTypes": object_types,
            "tags": tags,
            "collections": collections,
            "objects": json_objects,
        }),
    )?;

    Ok(exported)
}

#[allow(clippy::too_many_arguments)]
pub fn export_markdown_bundle_detached(
    vault_dir: &Path,
    gen_name: &str,
    db_path: &Path,
    gen_key: &LockedKey,
    subkeys: &GenerationSubkeys,
    hlc: Arc<HlcClock>,
    space_id: &str,
    dest_dir: &Path,
    dek: Option<&[u8; 32]>,
    include_attachments: bool,
) -> AppResult<usize> {
    let conn = vault_crypto::open_encrypted_connection(db_path, gen_key.as_bytes(), true)?;
    let ro_db = Database {
        conn,
        db_path: db_path.to_path_buf(),
        vault_dir: vault_dir.to_path_buf(),
        gen_name: gen_name.to_string(),
        gen_key: gen_key.clone(),
        normal_att_root: subkeys.normal_att_root.clone(),
        conf_att_root: Some(subkeys.conf_att_root.clone()),
        logical_vault_id: subkeys.logical_vault_id,
        hlc,
    };
    export_markdown_bundle(&ro_db, space_id, dest_dir, dek, include_attachments)
}

struct MarkdownImportContext {
    type_by_key: HashMap<String, String>,
    page_type_id: String,
    tag_map: HashMap<String, String>,
    canon_root: Option<PathBuf>,
}

impl MarkdownImportContext {
    fn load(db: &Database, space_id: &str, root_dir: Option<&Path>) -> AppResult<Self> {
        let types: Vec<ObjectType> = db.list_object_types(space_id)?;
        let page_type_id = types
            .iter()
            .find(|t| t.slug == "page")
            .or_else(|| types.first())
            .map(|t| t.id.clone())
            .ok_or_else(|| AppError::NotFound("page object type".into()))?;
        let mut type_by_key = HashMap::with_capacity(types.len() * 2);
        for t in types {
            type_by_key.insert(t.slug.to_lowercase(), t.id.clone());
            type_by_key.insert(t.name.to_lowercase(), t.id);
        }
        let tag_map = db
            .list_tags(space_id)?
            .into_iter()
            .map(|t| (t.name.to_lowercase(), t.id))
            .collect();
        let canon_root = root_dir.and_then(|r| fs::canonicalize(r).ok());
        Ok(Self {
            type_by_key,
            page_type_id,
            tag_map,
            canon_root,
        })
    }
}

pub fn import_markdown_or_json(
    db: &mut Database,
    space_id: &str,
    src_path: &Path,
    dek: Option<&[u8; 32]>,
) -> AppResult<ImportBundleReport> {
    vault_crypto::validate_local_disk_path(src_path)?;
    if !src_path.exists() {
        return Err(AppError::NotFound("import source path".into()));
    }

    if src_path.is_file() {
        let ext = src_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "zip" {
            return crate::capacities_import::import_capacities_bundle(
                db,
                src_path,
                &CapacitiesImportOptions {
                    space_id: Some(space_id.to_string()),
                    create_new_space: false,
                    new_space_name: None,
                    source_kind: "zip".into(),
                    skip_boilerplate_and_empty_logs: true,
                    merge_weblink_preview_images: true,
                    fetch_weblink_metadata: false,
                },
                dek,
            );
        }
        if ext == "json" {
            return import_json_export(db, space_id, src_path, dek);
        }
        if ext == "md" || ext == "markdown" || ext == "txt" {
            let mut report = ImportBundleReport::default();
            let mut ctx = MarkdownImportContext::load(db, space_id, src_path.parent())?;
            import_single_markdown_file(db, space_id, src_path, dek, &mut ctx, &mut report)?;
            return Ok(report);
        }
        return Err(AppError::Validation(
            "対応形式は .md / .markdown / space_export.json / Capacities .zip です。".into(),
        ));
    }

    let manifest_path = src_path.join("space_export.json");
    if manifest_path.is_file() {
        return import_json_export(db, space_id, &manifest_path, dek);
    }
    if crate::capacities_import::looks_like_capacities_folder(src_path) {
        return crate::capacities_import::import_capacities_bundle(
            db,
            src_path,
            &CapacitiesImportOptions {
                space_id: Some(space_id.to_string()),
                create_new_space: false,
                new_space_name: None,
                source_kind: "folder".into(),
                skip_boilerplate_and_empty_logs: true,
                merge_weblink_preview_images: true,
                fetch_weblink_metadata: false,
            },
            dek,
        );
    }

    let mut md_files = Vec::new();
    let mut visited_dirs = HashSet::new();
    collect_markdown_files(src_path, &mut md_files, &mut visited_dirs, 0)?;
    let mut report = ImportBundleReport::default();
    let mut ctx = MarkdownImportContext::load(db, space_id, Some(src_path))?;

    for chunk in md_files.chunks(IMPORT_TX_BATCH_SIZE) {
        db.conn.execute_batch("BEGIN IMMEDIATE;")?;
        for md_path in chunk {
            if let Err(e) =
                import_single_markdown_file(db, space_id, md_path, dek, &mut ctx, &mut report)
            {
                report.skipped += 1;
                if report.warnings.len() < 20 {
                    report.warnings.push(format!(
                        "{}: {e}",
                        md_path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
                    ));
                }
            }
        }
        if let Err(e) = db.conn.execute_batch("COMMIT;") {
            let _ = db.conn.execute_batch("ROLLBACK;");
            return Err(e.into());
        }
    }
    Ok(report)
}

fn collect_markdown_files(
    dir: &Path,
    out: &mut Vec<PathBuf>,
    visited_dirs: &mut HashSet<PathBuf>,
    depth: usize,
) -> AppResult<()> {
    if out.len() >= MAX_IMPORT_FILES || depth > MAX_IMPORT_DEPTH {
        return Ok(());
    }
    let Ok(canon) = fs::canonicalize(dir) else {
        return Ok(());
    };
    if !visited_dirs.insert(canon) {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(sym_meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if sym_meta.file_type().is_symlink() {
            continue;
        }
        if sym_meta.is_dir() {
            if p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with('.') || n == "media" || n == "attachments")
                .unwrap_or(false)
            {
                continue;
            }
            collect_markdown_files(&p, out, visited_dirs, depth + 1)?;
        } else if sym_meta.is_file() {
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "md" || ext == "markdown" {
                out.push(p);
                if out.len() >= MAX_IMPORT_FILES {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

fn ingest_bundle_file_asset(
    db: &mut Database,
    space_id: &str,
    file_path: &Path,
) -> AppResult<String> {
    let vault_dir = db.vault_dir.clone();
    let domain = db.domain_keys(space_id, false)?;
    let (file, src_meta) = win_fs::open_source_file_verified(file_path, &vault_dir)?;
    let (cls, staged) = sniff_and_stage_reader(
        &vault_dir,
        &domain,
        &src_meta.original_filename,
        file,
        src_meta.byte_len,
        None,
    )?;
    let summary = db.commit_staged_file_asset(
        space_id,
        false,
        &src_meta.original_filename,
        OriginZone::Internet,
        &cls,
        staged,
    )?;
    Ok(summary.id)
}

fn import_json_export(
    db: &mut Database,
    space_id: &str,
    json_path: &Path,
    dek: Option<&[u8; 32]>,
) -> AppResult<ImportBundleReport> {
    if fs::metadata(json_path)?.len() > MAX_IMPORT_JSON_BYTES {
        return Err(AppError::Validation(
            "JSONインポートファイルが上限（128 MiB）を超えています。".into(),
        ));
    }
    let parsed: Value = {
        let raw = fs::read_to_string(json_path)?;
        serde_json::from_str(&raw)?
    };
    let base_dir = json_path.parent();
    let mut report = ImportBundleReport::default();

    let types = db.list_object_types(space_id)?;
    let page_type_id = types
        .iter()
        .find(|t| t.slug == "page")
        .or_else(|| types.first())
        .map(|t| t.id.clone())
        .ok_or_else(|| AppError::NotFound("page object type".into()))?;
    let type_by_slug: HashMap<String, String> =
        types.iter().map(|t| (t.slug.clone(), t.id.clone())).collect();
    let type_by_name: HashMap<String, String> = types
        .iter()
        .map(|t| (t.name.to_lowercase(), t.id.clone()))
        .collect();

    let mut tag_by_name: HashMap<String, String> = db
        .list_tags(space_id)?
        .into_iter()
        .map(|t| (t.name.to_lowercase(), t.id))
        .collect();

    let items = parsed
        .get("objects")
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::Validation("認識できない JSON エクスポート形式です。".into()))?;

    let mut media_rel_to_new_id: HashMap<String, String> = HashMap::new();

    for chunk in items.chunks(IMPORT_TX_BATCH_SIZE) {
        db.conn.execute_batch("BEGIN IMMEDIATE;")?;
        for entry in chunk {
            let Some(obj_val) = entry.get("object") else {
                report.skipped += 1;
                continue;
            };
            let title = obj_val
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Untitled")
                .to_string();
            let subtitle = obj_val
                .get("subtitle")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let type_slug = obj_val
                .get("typeSlug")
                .and_then(|v| v.as_str())
                .unwrap_or("page");
            let type_name = obj_val
                .get("typeName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let type_id = type_by_slug
                .get(type_slug)
                .or_else(|| type_by_name.get(&type_name.to_lowercase()))
                .cloned()
                .unwrap_or_else(|| page_type_id.clone());

            let mut properties = obj_val.get("properties").cloned().unwrap_or_else(|| json!({}));

            let mut tag_ids = Vec::new();
            if let Some(tnames) = entry.get("tagNames").and_then(|v| v.as_array()) {
                for tv in tnames {
                    if let Some(tname) = tv.as_str().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                        let key = tname.to_lowercase();
                        if let Some(tid) = tag_by_name.get(&key) {
                            tag_ids.push(tid.clone());
                        } else if let Ok(created) = db.create_tag(CreateTagInput {
                            space_id: space_id.to_string(),
                            name: tname.to_string(),
                            color: "#6366F1".into(),
                            description: String::new(),
                            pinned: None,
                        }) {
                            tag_by_name.insert(key, created.id.clone());
                            tag_ids.push(created.id);
                        }
                    }
                }
            }

            let media_map_json = entry.get("mediaRelPaths").and_then(|v| v.as_object());
            let mut old_media_id_to_new: HashMap<String, String> = HashMap::new();
            if let (Some(base), Some(mm)) = (base_dir, media_map_json) {
                for (old_mid, rel_v) in mm {
                    if let Some(rel) = rel_v.as_str()
                        && let Ok(safe_rel) = security::validate_safe_filename(rel)
                    {
                        if let Some(existing_new) = media_rel_to_new_id.get(&safe_rel) {
                            old_media_id_to_new.insert(old_mid.clone(), existing_new.clone());
                        } else {
                            let cand_att = base.join("attachments").join(&safe_rel);
                            let cand_med = base.join("media").join(&safe_rel);
                            let target_p = if cand_att.is_file() { cand_att } else { cand_med };
                            if target_p.is_file()
                                && let Ok(new_id) = ingest_bundle_file_asset(db, space_id, &target_p)
                            {
                                report.imported_media += 1;
                                media_rel_to_new_id.insert(safe_rel, new_id.clone());
                                old_media_id_to_new.insert(old_mid.clone(), new_id);
                            }
                        }
                    }
                }
            }

            // Remap primaryAssetId if present (or strip broken cross-vault asset reference)
            if let Some(p_obj) = properties.as_object_mut()
                && let Some(old_pid) = p_obj
                    .get("primaryAssetId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            {
                if let Some(new_pid) = old_media_id_to_new.get(&old_pid) {
                    p_obj.insert("primaryAssetId".into(), Value::String(new_pid.clone()));
                } else {
                    p_obj.remove("primaryAssetId");
                }
            }

            let cover_media_id = obj_val
                .get("coverMediaId")
                .and_then(|v| v.as_str())
                .and_then(|old| old_media_id_to_new.get(old).cloned());

            let mut initial_blocks: Vec<BlockInput> = Vec::new();
            if let Some(barr) = entry.get("blocks").and_then(|v| v.as_array()) {
                for bv in barr {
                    let btype = bv
                        .get("blockType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("paragraph");
                    if security::validate_block_type(btype).is_err() {
                        continue;
                    }
                    let content = bv
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let mut props = bv.get("props").cloned().unwrap_or_else(|| json!({}));
                    if matches!(btype, "image" | "attachment") {
                        let old_aid = props
                            .get("assetId")
                            .and_then(|v| v.as_str())
                            .or_else(|| props.get("mediaId").and_then(|v| v.as_str()))
                            .map(|s| s.to_string());
                        if let Some(old_id) = old_aid {
                            if let Some(new_id) = old_media_id_to_new.get(&old_id) {
                                if let Some(obj_m) = props.as_object_mut() {
                                    if btype == "image" {
                                        obj_m.insert("mediaId".into(), Value::String(new_id.clone()));
                                    }
                                    obj_m.insert("assetId".into(), Value::String(new_id.clone()));
                                }
                            } else {
                                // Skip unexported attachment blocks so FK asset checks succeed cleanly
                                continue;
                            }
                        } else {
                            continue;
                        }
                    }
                    initial_blocks.push(BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: btype.to_string(),
                        content,
                        props,
                    });
                }
            }

            let daily_date = obj_val
                .get("dailyDate")
                .and_then(|v| v.as_str())
                .filter(|d| security::validate_date_yyyy_mm_dd(d).is_ok())
                .map(|s| s.to_string());
            let safe_daily_date = match daily_date {
                Some(ref d) => {
                    let exists: bool = db
                        .conn
                        .prepare_cached(
                            "SELECT EXISTS(SELECT 1 FROM objects WHERE space_id = ?1 AND daily_date = ?2 AND deleted_at IS NULL)",
                        )
                        .and_then(|mut s| s.query_row(params![space_id, d], |r| r.get(0)))
                        .unwrap_or(false);
                    if exists { None } else { Some(d.clone()) }
                }
                None => None,
            };

            let orig_created_at = obj_val.get("createdAt").and_then(|v| v.as_str());
            let orig_updated_at = obj_val.get("updatedAt").and_then(|v| v.as_str());

            let create_res = db.create_object_id_with_timestamps(
                None,
                CreateObjectInput {
                    space_id: space_id.to_string(),
                    type_id,
                    title,
                    subtitle,
                    icon: obj_val.get("icon").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    cover_color: obj_val
                        .get("coverColor")
                        .and_then(|v| v.as_str())
                        .filter(|c| security::validate_color(c).is_ok())
                        .map(|s| s.to_string()),
                    cover_media_id,
                    daily_date: safe_daily_date,
                    properties: Some(properties),
                    tag_ids: if tag_ids.is_empty() { None } else { Some(tag_ids) },
                    collection_ids: None,
                    initial_blocks: if initial_blocks.is_empty() {
                        None
                    } else {
                        Some(initial_blocks)
                    },
                },
                true,
                false,
                false,
                dek,
                orig_created_at,
                orig_updated_at,
            );
            match create_res {
                Ok(_) => report.imported_objects += 1,
                Err(e) => {
                    report.skipped += 1;
                    if report.warnings.len() < 20 {
                        report.warnings.push(e.to_string());
                    }
                }
            }
        }
        if let Err(e) = db.conn.execute_batch("COMMIT;") {
            let _ = db.conn.execute_batch("ROLLBACK;");
            return Err(e.into());
        }
    }

    Ok(report)
}

fn import_single_markdown_file(
    db: &mut Database,
    space_id: &str,
    md_path: &Path,
    dek: Option<&[u8; 32]>,
    ctx: &mut MarkdownImportContext,
    report: &mut ImportBundleReport,
) -> AppResult<()> {
    if fs::metadata(md_path)?.len() > MAX_IMPORT_MD_BYTES {
        return Err(AppError::Validation(
            "Markdownファイルが上限（16 MiB）を超えています。".into(),
        ));
    }
    let raw = fs::read_to_string(md_path)?;
    let (fm, body) = split_yaml_frontmatter(&raw);

    let file_stem = md_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Imported Note")
        .to_string();

    let mut title = fm.get("title").cloned().unwrap_or_default();
    let subtitle = fm.get("subtitle").cloned().filter(|s| !s.is_empty());
    let mut blocks: Vec<BlockInput> = Vec::new();
    let mut in_code = false;
    let mut code_lang = String::new();
    let mut code_lines: Vec<String> = Vec::new();

    let body_lines: Vec<&str> = body.lines().collect();
    let mut line_idx = 0usize;
    while line_idx < body_lines.len() {
        let line = body_lines[line_idx];
        let trimmed = line.trim_end();
        if let Some(fence) = trimmed.strip_prefix("```") {
            if in_code {
                blocks.push(BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "code".into(),
                    content: code_lines.join("\n"),
                    props: json!({ "language": if code_lang.is_empty() { "plaintext" } else { &code_lang } }),
                });
                code_lines.clear();
                code_lang.clear();
                in_code = false;
            } else {
                in_code = true;
                code_lang = fence.trim().to_string();
            }
            line_idx += 1;
            continue;
        }
        if in_code {
            code_lines.push(line.to_string());
            line_idx += 1;
            continue;
        }

        if trimmed.is_empty() {
            line_idx += 1;
            continue;
        }
        if trimmed == "---" || trimmed == "***" {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "divider".into(),
                content: String::new(),
                props: json!({}),
            });
            line_idx += 1;
            continue;
        }

        // GFM Markdown table (`| col1 | col2 |` or `col1 | col2` followed by delimiter row)
        let ltrim_tbl = trimmed.trim_start();
        if ltrim_tbl.contains('|') && line_idx + 1 < body_lines.len() {
            let started_with_pipe = ltrim_tbl.starts_with('|');
            let raw_headers = crate::capacities_import::split_gfm_table_row(ltrim_tbl);
            if let Some(alignments) = crate::capacities_import::parse_gfm_delimiter_alignments(
                body_lines[line_idx + 1].trim(),
                raw_headers.len(),
            ) {
                let headers: Vec<String> = raw_headers
                    .into_iter()
                    .map(|c| crate::capacities_import::unescape_gfm_table_br(&c))
                    .collect();
                line_idx += 2;
                let mut rows: Vec<Vec<String>> = Vec::new();
                while line_idx < body_lines.len() {
                    let row_trim = body_lines[line_idx].trim();
                    if row_trim.is_empty() {
                        break;
                    }
                    let is_row = if started_with_pipe {
                        row_trim.starts_with('|')
                    } else {
                        row_trim.contains('|')
                    };
                    if !is_row {
                        break;
                    }
                    let parsed_cells = crate::capacities_import::split_gfm_table_row(row_trim);
                    let mut norm_row = Vec::with_capacity(headers.len());
                    for col_i in 0..headers.len() {
                        let cell_raw = parsed_cells.get(col_i).map(String::as_str).unwrap_or("");
                        norm_row.push(crate::capacities_import::unescape_gfm_table_br(cell_raw));
                    }
                    rows.push(norm_row);
                    line_idx += 1;
                }
                if rows.is_empty() {
                    rows.push(vec![String::new(); headers.len()]);
                }
                let md_table = crate::capacities_import::format_gfm_table_markdown(
                    &headers,
                    &alignments,
                    &rows,
                );
                blocks.push(BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "table".into(),
                    content: md_table,
                    props: json!({
                        "headers": headers,
                        "alignments": alignments,
                        "rows": rows,
                    }),
                });
                continue;
            }
        }

        if let Some(h1) = trimmed.strip_prefix("# ") {
            if title.is_empty() {
                title = h1.trim().to_string();
                line_idx += 1;
                continue;
            }
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "heading1".into(),
                content: h1.trim().to_string(),
                props: json!({}),
            });
            line_idx += 1;
            continue;
        }
        if let Some(h2) = trimmed.strip_prefix("## ") {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "heading2".into(),
                content: h2.trim().to_string(),
                props: json!({}),
            });
            line_idx += 1;
            continue;
        }
        if let Some(h3) = trimmed.strip_prefix("### ") {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "heading3".into(),
                content: h3.trim().to_string(),
                props: json!({}),
            });
            line_idx += 1;
            continue;
        }
        if let Some(h4) = trimmed.strip_prefix("#### ") {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "heading4".into(),
                content: h4.trim().to_string(),
                props: json!({}),
            });
            line_idx += 1;
            continue;
        }

        if trimmed.starts_with("![")
            && trimmed.ends_with(')')
            && let Some(sep) = trimmed.find("](")
        {
            let caption = &trimmed[2..sep];
            let rel_target = &trimmed[sep + 2..trimmed.len() - 1];
            if let Some(img_path) =
                resolve_local_import_image(md_path, ctx.canon_root.as_deref(), rel_target)
                && let Ok(new_aid) = ingest_bundle_file_asset(db, space_id, &img_path)
            {
                report.imported_media += 1;
                blocks.push(BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "image".into(),
                    content: String::new(),
                    props: json!({ "mediaId": new_aid, "assetId": new_aid, "caption": caption }),
                });
                line_idx += 1;
                continue;
            }
        }

        let leading_spaces = line.chars().take_while(|c| *c == ' ').count();
        let indent = (leading_spaces / 2).min(4);
        let ltrim = trimmed.trim_start();

        if let Some(rest) = ltrim
            .strip_prefix("- [x] ")
            .or_else(|| ltrim.strip_prefix("- [X] "))
        {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "todo".into(),
                content: rest.to_string(),
                props: json!({ "checked": true, "priority": "medium", "indent": indent }),
            });
        } else if let Some(rest) = ltrim.strip_prefix("- [ ] ") {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "todo".into(),
                content: rest.to_string(),
                props: json!({ "checked": false, "priority": "medium", "indent": indent }),
            });
        } else if let Some(rest) = ltrim.strip_prefix("- ").or_else(|| ltrim.strip_prefix("* ")) {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "bullet".into(),
                content: rest.to_string(),
                props: if indent > 0 {
                    json!({ "indent": indent })
                } else {
                    json!({})
                },
            });
        } else if let Some(rest) = strip_numbered_prefix(ltrim) {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "numbered".into(),
                content: rest.to_string(),
                props: if indent > 0 {
                    json!({ "indent": indent })
                } else {
                    json!({})
                },
            });
        } else if let Some(rest) = ltrim.strip_prefix("> ") {
            if rest.starts_with("[!") {
                let msg = rest
                    .split_once(']')
                    .map(|x| x.1.trim())
                    .unwrap_or("")
                    .to_string();
                if !msg.is_empty() {
                    blocks.push(BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: "callout".into(),
                        content: msg,
                        props: json!({ "tone": "info" }),
                    });
                }
            } else {
                blocks.push(BlockInput {
                    id: None,
                    sort_key: None,
                    block_type: "quote".into(),
                    content: rest.to_string(),
                    props: json!({}),
                });
            }
        } else {
            blocks.push(BlockInput {
                id: None,
                sort_key: None,
                block_type: "paragraph".into(),
                content: trimmed.to_string(),
                props: json!({}),
            });
        }
        line_idx += 1;
    }

    if in_code && !code_lines.is_empty() {
        blocks.push(BlockInput {
            id: None,
            sort_key: None,
            block_type: "code".into(),
            content: code_lines.join("\n"),
            props: json!({ "language": if code_lang.is_empty() { "plaintext" } else { &code_lang } }),
        });
    }

    if title.is_empty() {
        title = file_stem;
    }

    let requested_type = fm
        .get("type_slug")
        .or_else(|| fm.get("type"))
        .map(|s| s.to_lowercase());
    let type_id = requested_type
        .and_then(|rt| ctx.type_by_key.get(&rt).cloned())
        .unwrap_or_else(|| ctx.page_type_id.clone());

    let mut tag_ids = Vec::new();
    if let Some(raw_tags) = fm.get("tags") {
        for piece in raw_tags.trim_matches(['[', ']']).split(',') {
            let clean = piece.trim().trim_matches(['"', '\'', '#']);
            if clean.is_empty() {
                continue;
            }
            let key = clean.to_lowercase();
            if let Some(tid) = ctx.tag_map.get(&key) {
                tag_ids.push(tid.clone());
            } else if let Ok(created) = db.create_tag(CreateTagInput {
                space_id: space_id.to_string(),
                name: clean.to_string(),
                color: "#6366F1".into(),
                description: String::new(),
                pinned: None,
            }) {
                ctx.tag_map.insert(key, created.id.clone());
                tag_ids.push(created.id);
            }
        }
    }

    db.create_object_id_with_confidential(
        CreateObjectInput {
            space_id: space_id.to_string(),
            type_id,
            title,
            subtitle,
            icon: None,
            cover_color: None,
            cover_media_id: None,
            daily_date: None,
            properties: None,
            tag_ids: if tag_ids.is_empty() { None } else { Some(tag_ids) },
            collection_ids: None,
            initial_blocks: if blocks.is_empty() { None } else { Some(blocks) },
        },
        false,
        dek,
    )?;
    report.imported_objects += 1;
    Ok(())
}

fn split_yaml_frontmatter(raw: &str) -> (HashMap<String, String>, &str) {
    let mut map = HashMap::new();
    let trimmed = raw.trim_start_matches('\u{feff}');
    if !trimmed.starts_with("---\n") && !trimmed.starts_with("---\r\n") {
        return (map, trimmed);
    }
    let after_open = if let Some(s) = trimmed.strip_prefix("---\r\n") {
        s
    } else {
        &trimmed[4..]
    };
    let mut offset = 0usize;
    let mut closing: Option<(usize, usize)> = None;
    for line in after_open.split_inclusive('\n') {
        let stripped = line.trim_end_matches(['\r', '\n']);
        if stripped == "---" {
            closing = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((yaml_end, body_start)) = closing else {
        return (map, trimmed);
    };
    let yaml = &after_open[..yaml_end];
    let body = after_open[body_start..]
        .trim_start_matches('\r')
        .trim_start_matches('\n');
    for line in yaml.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_string();
            let val = v.trim().trim_matches('"').trim_matches('\'').to_string();
            if !key.is_empty() && !val.is_empty() {
                map.insert(key, val);
            }
        }
    }
    (map, body)
}

fn strip_numbered_prefix(s: &str) -> Option<&str> {
    let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    s[digits..].strip_prefix(". ")
}

fn resolve_local_import_image(
    md_path: &Path,
    canon_root: Option<&Path>,
    rel_target: &str,
) -> Option<PathBuf> {
    if rel_target.starts_with("http://")
        || rel_target.starts_with("https://")
        || rel_target.starts_with("data:")
    {
        return None;
    }
    let md_dir = md_path.parent()?;
    let candidate = md_dir.join(rel_target);
    let canon = fs::canonicalize(&candidate).ok()?;
    let fallback_root;
    let allowed_root = match canon_root {
        Some(r) => r,
        None => {
            fallback_root = fs::canonicalize(md_dir).ok()?;
            &fallback_root
        }
    };
    if canon.starts_with(allowed_root) && canon.is_file() {
        Some(canon)
    } else {
        None
    }
}

fn escape_yaml_str(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', " ")
        .replace('\r', "")
}

fn sanitize_filename_keep_ext(input: &str) -> String {
    let norm = win_fs::normalize_imported_display_name(input);
    norm.chars()
        .map(|c| if c.is_whitespace() { '_' } else { c })
        .collect()
}

fn sanitize_path_segment(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            other => other,
        })
        .take(64)
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        "untitled".to_string()
    } else if security::is_windows_reserved_name(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}
