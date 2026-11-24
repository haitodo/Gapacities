use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};
use zeroize::Zeroizing;

use crate::blob_store;
use crate::db::{strip_mention_markup, Database};
use crate::error::{AppError, AppResult};
use crate::models::{
    BackupSnapshotInfo, BlockInput, CreateObjectInput, CreateTagInput, ImportBundleReport,
    ListObjectsFilter, ObjectType, VaultHealthReport,
};
use crate::security;
use crate::vault_crypto::{
    self, LockedKey, GEN_DB_FILE, GEN_KEY_FILE, GEN_SHA_FILE, VAULTS_DIR_NAME,
};

const MAX_RETAINED_AUTO_SNAPSHOTS: usize = 25;
const MAX_RETAINED_MANUAL_SNAPSHOTS: usize = 25;
const MAX_RETAINED_PRE_SNAPSHOTS: usize = 10;
const MAX_RETAINED_INACTIVE_LIVE: usize = 5;
const MAX_IMPORT_FILES: usize = 10_000;
const MAX_IMPORT_DEPTH: usize = 32;
const IMPORT_TX_BATCH_SIZE: usize = 100;
const MAX_IMPORT_MD_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB per MD file
const MAX_IMPORT_JSON_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB per JSON manifest
const MAX_BACKUP_BLOBS: u64 = 100_000;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupBundleManifest {
    version: u32,
    created_at: String,
    db_sha256: String,
    db_size: u64,
    blob_count: u64,
}

/// Staged decrypted `.gcap` v5 archive (DB + re-encrypted CAS blobs) produced outside the global mutex.
pub struct StagedGcapImport {
    pub _staging: TempDir,
    pub staged_db: PathBuf,
    pub staged_blobs_root: PathBuf,
    pub staged_blob_hashes: Vec<String>,
    pub ephemeral_key: LockedKey,
    pub backup_conf_dek: LockedKey,
}

/// Lightweight check (no full SHA-256 reads) to decide whether an automatic 12-hour snapshot is due.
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

/// Lightweight directory-name scan to find the most recent non-active snapshot timestamp
/// without reading or hashing any snapshot files on disk.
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

    // Rotate to a brand-new 256-bit key for this immutable snapshot generation
    let snap_key = LockedKey::random();
    vault_crypto::copy_to_encrypted_file_ex(src_conn, &staging_db, snap_key.as_bytes(), exclusive, true)?;

    let size_bytes = fs::metadata(&staging_db)?.len();
    let sha = security::sha256_file(&staging_db)?;

    let wrapped_key = vault_crypto::wrap_generation_key(vmk, &gen_name, &snap_key)?;
    vault_crypto::atomic_write_file(&staging.path().join(GEN_KEY_FILE), wrapped_key.as_bytes())?;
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

/// Create an encrypted immutable generation snapshot with a freshly rotated 256-bit ChaCha20-Poly1305 key.
/// Zero plaintext bytes ever touch disk.
pub fn create_atomic_snapshot(
    db: &Database,
    vmk: &LockedKey,
    tag: &str,
) -> AppResult<BackupSnapshotInfo> {
    create_snapshot_from_conn(&db.vault_dir, &db.gen_name, &db.conn, vmk, tag, true)
}

/// Create an encrypted snapshot using an independent read-only connection so background
/// and manual snapshots never block interactive UI database access.
pub fn create_atomic_snapshot_detached(
    vault_dir: &Path,
    active_gen: &str,
    src_db_path: &Path,
    src_key: &LockedKey,
    vmk: &LockedKey,
    tag: &str,
) -> AppResult<BackupSnapshotInfo> {
    let src_conn = vault_crypto::open_encrypted_connection(src_db_path, src_key.as_bytes(), true)?;
    create_snapshot_from_conn(vault_dir, active_gen, &src_conn, vmk, tag, false)
}

/// List all non-active encrypted generation snapshots in `vault/vaults/`.
/// By default (`verify_hashes = false`), reads cached sidecar checksums in O(1) without hashing gigabytes
/// on every Settings modal open. Single-entry I/O errors (e.g. concurrent prune) are skipped safely.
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

pub fn verify_vault_health_conn(
    conn: &Connection,
    vault_dir: &Path,
    gen_name: &str,
    db_path: &Path,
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
    let wal_size_bytes = fs::metadata(PathBuf::from(wal_os)).map(|m| m.len()).unwrap_or(0);
    let media_size_bytes = blob_store::total_blobs_disk_bytes(vault_dir);

    let (total_spaces, total_objects, total_blocks, total_links): (i64, i64, i64, i64) = conn
        .prepare_cached(
            "SELECT
                (SELECT COUNT(*) FROM spaces),
                (SELECT COUNT(*) FROM objects WHERE deleted_at IS NULL),
                (SELECT COUNT(*) FROM blocks),
                (SELECT COUNT(*) FROM object_links)",
        )?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;

    let last_backup_at = latest_snapshot_timestamp(vault_dir, Some(gen_name));

    Ok(VaultHealthReport {
        integrity_ok,
        integrity_details,
        foreign_keys_ok: fk_violations == 0,
        db_size_bytes,
        wal_size_bytes,
        media_size_bytes,
        total_spaces,
        total_objects,
        total_blocks,
        total_links,
        vault_directory: vault_dir.to_string_lossy().to_string(),
        last_backup_at,
    })
}

pub fn verify_vault_health(db: &Database) -> AppResult<VaultHealthReport> {
    verify_vault_health_conn(&db.conn, &db.vault_dir, &db.gen_name, &db.db_path)
}

/// Run full `PRAGMA integrity_check` & `PRAGMA foreign_key_check` on a detached read-only WAL connection
/// so vault health diagnostics never block interactive UI reads or writes.
pub fn verify_vault_health_detached(
    vault_dir: &Path,
    gen_name: &str,
    db_path: &Path,
    gen_key: &LockedKey,
) -> AppResult<VaultHealthReport> {
    let conn = vault_crypto::open_encrypted_connection(db_path, gen_key.as_bytes(), true)?;
    verify_vault_health_conn(&conn, vault_dir, gen_name, db_path)
}

/// Restore a verified encrypted snapshot generation into a brand-new `live-*` generation with a freshly
/// rotated 256-bit key, atomically flipping the `CURRENT` pointer while keeping the previous generation intact.
pub fn restore_snapshot_generation(
    vault_dir: &Path,
    active_db: Option<&Database>,
    vmk: &LockedKey,
    gen_name: &str,
) -> AppResult<(String, LockedKey)> {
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

    // Verify SHA-256 sidecar if present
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

    // Prior `live-*` generations with an uncheckpointed `-wal` sidecar cannot recover on READ_ONLY handles;
    // copy into a temporary staging dir and open RW so SQLite recovers WAL safely without mutating the snapshot.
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

    // Safety net: snapshot current live DB before switching
    if let Some(db) = active_db {
        create_atomic_snapshot(db, vmk, "pre_restore")?;
    }

    build_and_activate_live_from_conn(vault_dir, vmk, &src_conn, None)
}

/// Build a fresh `live-*` encrypted generation (with a rotated 256-bit key) from a verified
/// encrypted source SQLite connection, optionally re-keying confidential fields, and atomically switch `CURRENT`.
pub fn build_and_activate_live_from_conn(
    vault_dir: &Path,
    vmk: &LockedKey,
    src_conn: &Connection,
    rekey_conf: Option<(&[u8; 32], &[u8; 32])>,
) -> AppResult<(String, LockedKey)> {
    let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
    fs::create_dir_all(&vaults_dir)?;

    let new_gen = vault_crypto::new_generation_name("live");
    let new_key = LockedKey::random();
    let staging = TempDir::new_in(&vaults_dir)?;
    let staging_db = staging.path().join(GEN_DB_FILE);

    // Copy once (skipping duplicate pre-reopen check because we immediately open & verify once below)
    vault_crypto::copy_to_encrypted_file_ex(src_conn, &staging_db, new_key.as_bytes(), true, false)?;

    let media_key = blob_store::derive_media_key(vmk);
    {
        let mut db = Database::open_encrypted(
            vault_dir,
            &staging_db,
            new_gen.clone(),
            new_key.clone(),
            media_key,
            false,
        )?;
        if let Some((old_dek, new_dek)) = rekey_conf {
            crate::db::rekey_confidential_db_conn(&mut db.conn, old_dek, new_dek)?;
        }
        vault_crypto::verify_sqlite_integrity(&db.conn)?;
    }

    let wrapped = vault_crypto::wrap_generation_key(vmk, &new_gen, &new_key)?;
    vault_crypto::atomic_write_file(&staging.path().join(GEN_KEY_FILE), wrapped.as_bytes())?;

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

fn export_encrypted_vault_from_conn(
    vault_dir: &Path,
    src_conn: &Connection,
    media_key: &LockedKey,
    conf_dek: &[u8; 32],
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

    // Online backup into a ChaCha20-Poly1305 encrypted temp DB (zero plaintext DB temp files!)
    vault_crypto::copy_to_encrypted_file_ex(
        src_conn,
        &enc_tmp_db,
        ephemeral_key.as_bytes(),
        exclusive,
        true,
    )?;

    // Collect distinct CAS blob hashes referenced by media_assets in this DB snapshot
    let blob_hashes: Vec<String> = {
        let mut stmt = src_conn
            .prepare("SELECT DISTINCT sha256 FROM media_assets ORDER BY sha256 ASC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            let h = r?;
            if blob_store::blob_path(vault_dir, &h)
                .map(|p| p.is_file())
                .unwrap_or(false)
            {
                out.push(h);
            }
        }
        out
    };

    let db_len = fs::metadata(&enc_tmp_db)?.len();
    let db_sha256 = security::sha256_file(&enc_tmp_db)?;

    let manifest = BackupBundleManifest {
        version: 5,
        created_at: crate::db::now_iso(),
        db_sha256,
        db_size: db_len,
        blob_count: blob_hashes.len() as u64,
    };
    let manifest_bytes = serde_json::to_vec(&manifest)?;

    // Stream directly into a temp file beside `dest_path` using constant ~1 MiB AEAD chunks (zero RAM spike!)
    let dest_parent = match dest_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(dest_parent)?;
    let tmp_out = NamedTempFile::new_in(dest_parent)?;
    let buffered_out = BufWriter::with_capacity(256 * 1024, tmp_out);
    let mut writer = security::GcapStreamWriter::new(buffered_out, passphrase)?;

    writer.write_all_encrypted(ephemeral_key.as_bytes())?;
    writer.write_all_encrypted(conf_dek)?;
    writer.write_all_encrypted(&(manifest_bytes.len() as u32).to_be_bytes())?;
    writer.write_all_encrypted(&manifest_bytes)?;
    writer.write_all_encrypted(&db_len.to_be_bytes())?;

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

    // Stream every referenced encrypted CAS blob into the authenticated `.gcap` v5 stream
    for sha in &blob_hashes {
        let plain = blob_store::read_decrypted_blob(vault_dir, media_key, sha)?;
        writer.write_all_encrypted(sha.as_bytes())?;
        writer.write_all_encrypted(&(plain.len() as u64).to_be_bytes())?;
        writer.write_all_encrypted(&plain)?;
    }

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

/// Export an encrypted portable `.gcap` v5 streaming bundle (`GCAP0005`: chunked Argon2id + AES-256-GCM
/// wrapping ChaCha20 DB + ephemeral DB key + `conf_dek` + all external CAS media blobs).
pub fn export_encrypted_vault(
    db: &Database,
    conf_dek: &[u8; 32],
    dest_path: &Path,
    passphrase: &str,
) -> AppResult<u64> {
    export_encrypted_vault_from_conn(
        &db.vault_dir,
        &db.conn,
        &db.media_key,
        conf_dek,
        dest_path,
        passphrase,
        true,
    )
}

/// Detached `.gcap` v5 streaming export running completely outside the global runtime mutex.
pub fn export_encrypted_vault_detached(
    vault_dir: &Path,
    src_db_path: &Path,
    src_key: &LockedKey,
    media_key: &LockedKey,
    conf_dek: &LockedKey,
    dest_path: &Path,
    passphrase: &str,
) -> AppResult<u64> {
    let src_conn = vault_crypto::open_encrypted_connection(src_db_path, src_key.as_bytes(), true)?;
    export_encrypted_vault_from_conn(
        vault_dir,
        &src_conn,
        media_key,
        conf_dek.as_bytes(),
        dest_path,
        passphrase,
        false,
    )
}

/// Stage, stream-decrypt, re-encrypt blobs under `target_media_key`, and integrity-verify a `.gcap` v5 archive
/// completely outside the global runtime mutex (constant ~2 MiB peak RAM).
pub fn stage_decrypted_gcap(
    vault_dir: &Path,
    target_media_key: &LockedKey,
    src_path: &Path,
    passphrase: &str,
) -> AppResult<StagedGcapImport> {
    vault_crypto::validate_local_disk_path(src_path)?;
    let file = File::open(src_path)?;
    let mut reader = security::GcapStreamReader::new(BufReader::with_capacity(256 * 1024, file), passphrase)?;

    let mut key_buf = Zeroizing::new([0u8; 32]);
    reader.read_exact_decrypted(&mut *key_buf)?;
    let ephemeral_key = LockedKey::from_slice(&*key_buf)?;

    let mut conf_buf = Zeroizing::new([0u8; 32]);
    reader.read_exact_decrypted(&mut *conf_buf)?;
    let backup_conf_dek = LockedKey::from_slice(&*conf_buf)?;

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
    if manifest.version != 5 {
        return Err(AppError::Integrity(format!(
            "Unsupported backup manifest version: {}",
            manifest.version
        )));
    }
    if manifest.blob_count > MAX_BACKUP_BLOBS {
        return Err(AppError::Integrity("Backup blob count exceeds safety limit".into()));
    }

    let mut dlen_buf = [0u8; 8];
    reader.read_exact_decrypted(&mut dlen_buf)?;
    let db_len = u64::from_be_bytes(dlen_buf);
    if db_len != manifest.db_size {
        return Err(AppError::Integrity("Backup DB size mismatch with manifest".into()));
    }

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
    }

    // Stream & verify every bundled CAS blob, re-encrypting immediately under target vault's media_key
    let staged_blobs_root = staging.path().to_path_buf();
    let mut staged_blob_hashes = Vec::with_capacity(manifest.blob_count.min(4096) as usize);
    for _ in 0..manifest.blob_count {
        let mut sha_bytes = [0u8; 64];
        reader.read_exact_decrypted(&mut sha_bytes)?;
        let sha_str = std::str::from_utf8(&sha_bytes)
            .map_err(|_| AppError::Integrity("Invalid UTF-8 in backup blob digest".into()))?
            .to_string();
        blob_store::validate_sha256_hex(&sha_str)?;

        let mut blen_buf = [0u8; 8];
        reader.read_exact_decrypted(&mut blen_buf)?;
        let blob_len = usize::try_from(u64::from_be_bytes(blen_buf))
            .map_err(|_| AppError::Integrity("Backup blob size overflow".into()))?;
        if blob_len > security::MAX_MEDIA_BYTES {
            return Err(AppError::Integrity("Backup blob exceeds maximum media size".into()));
        }
        let mut plain = vec![0u8; blob_len];
        if blob_len > 0 {
            reader.read_exact_decrypted(&mut plain)?;
        }
        if security::sha256_hex(&plain) != sha_str {
            return Err(AppError::Integrity("Backup media blob SHA-256 mismatch".into()));
        }
        blob_store::write_encrypted_blob(&staged_blobs_root, target_media_key, &sha_str, &plain)?;
        staged_blob_hashes.push(sha_str);
    }

    // Confirm exact authenticated EOF (rejects trailing garbage or truncated stream)
    reader.finish_eof()?;

    // Verify integrity of the decrypted DB before touching the active vault runtime
    {
        let src_conn =
            vault_crypto::open_encrypted_connection(&staged_db, ephemeral_key.as_bytes(), true)?;
        vault_crypto::verify_sqlite_integrity(&src_conn)?;
    }

    Ok(StagedGcapImport {
        _staging: staging,
        staged_db,
        staged_blobs_root,
        staged_blob_hashes,
        ephemeral_key,
        backup_conf_dek,
    })
}

/// Activate a pre-staged `.gcap` v5 backup: installs re-encrypted CAS blobs idempotently,
/// builds a fresh `live-*` generation, re-keys confidential rows, and flips `CURRENT` atomically.
pub fn activate_staged_gcap(
    vault_dir: &Path,
    active_db: Option<&Database>,
    vmk: &LockedKey,
    target_conf_dek: Option<&[u8; 32]>,
    staged: StagedGcapImport,
) -> AppResult<(String, LockedKey, LockedKey)> {
    let src_conn =
        vault_crypto::open_encrypted_connection(&staged.staged_db, staged.ephemeral_key.as_bytes(), true)?;

    if let Some(db) = active_db {
        create_atomic_snapshot(db, vmk, "pre_import")?;
    }

    // Install staged encrypted CAS blobs into `vault/blobs/` before activating the new DB generation
    for sha in &staged.staged_blob_hashes {
        let src_blob = blob_store::blob_path(&staged.staged_blobs_root, sha)?;
        let dst_blob = blob_store::blob_path(vault_dir, sha)?;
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

    let rekey_pair = target_conf_dek
        .filter(|target| *target != staged.backup_conf_dek.as_bytes())
        .map(|target| (staged.backup_conf_dek.as_bytes(), target));

    let (new_gen, new_key) =
        build_and_activate_live_from_conn(vault_dir, vmk, &src_conn, rekey_pair)?;

    let effective_conf = match target_conf_dek {
        Some(target) => LockedKey::from_slice(target)?,
        None => staged.backup_conf_dek,
    };
    Ok((new_gen, new_key, effective_conf))
}

/// Convenience helper for synchronous `.gcap` v5 import (used by tests and CLI paths).
pub fn import_encrypted_vault_to_generation(
    vault_dir: &Path,
    active_db: Option<&Database>,
    vmk: &LockedKey,
    target_conf_dek: Option<&[u8; 32]>,
    src_path: &Path,
    passphrase: &str,
) -> AppResult<(String, LockedKey, LockedKey)> {
    let target_media_key = blob_store::derive_media_key(vmk);
    let staged = stage_decrypted_gcap(vault_dir, &target_media_key, src_path, passphrase)?;
    activate_staged_gcap(vault_dir, active_db, vmk, target_conf_dek, staged)
}

/// Export ALL active objects in a space to Markdown + local media assets + complete `space_export.json`.
/// Paginates through the entire space (no 2,000-object truncation!).
pub fn export_markdown_bundle(
    db: &Database,
    space_id: &str,
    dest_dir: &Path,
    dek: Option<&[u8; 32]>,
) -> AppResult<usize> {
    vault_crypto::validate_local_disk_path(dest_dir)?;
    vault_crypto::reject_path_inside_vault(dest_dir, &db.vault_dir)?;
    fs::create_dir_all(dest_dir)?;
    let export_media_dir = dest_dir.join("media");

    // Fetch ALL objects across pages (500 per page) so large vaults are never truncated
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
    let tag_map: HashMap<String, String> = tags.iter().map(|t| (t.id.clone(), t.name.clone())).collect();
    let col_map: HashMap<String, String> = collections
        .iter()
        .map(|c| (c.id.clone(), c.name.clone()))
        .collect();

    // Load media lookup table (media_id -> (filename, export_rel_name))
    let mut media_lookup: HashMap<String, (String, String)> = HashMap::new();
    {
        let mut stmt = db
            .conn
            .prepare("SELECT id, filename, sha256, mime_type FROM media_assets WHERE space_id = ?1")?;
        let rows = stmt.query_map(params![space_id], |r| {
            let id: String = r.get(0)?;
            let filename: String = r.get(1)?;
            let sha256: String = r.get(2)?;
            let mime: String = r.get(3)?;
            let ext = match mime.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                "image/gif" => "gif",
                "image/webp" => "webp",
                _ => "bin",
            };
            Ok((id, filename, format!("{sha256}.{ext}")))
        })?;
        for r in rows.flatten() {
            media_lookup.insert(r.0, (r.1, r.2));
        }
    }

    let mut copied_media: HashSet<String> = HashSet::new();
    let mut ensure_media_copied = |media_id: &str| -> AppResult<Option<(String, String)>> {
        let Some((orig_name, rel_path)) = media_lookup.get(media_id) else {
            return Ok(None);
        };
        let Ok(safe_rel) = security::validate_safe_filename(rel_path) else {
            return Ok(None);
        };
        if !copied_media.contains(&safe_rel) {
            let (_, _, _, _, bytes) = db.load_image_bytes(media_id)?;
            fs::create_dir_all(&export_media_dir)?;
            fs::write(export_media_dir.join(&safe_rel), bytes)?;
            copied_media.insert(safe_rel.clone());
        }
        Ok(Some((orig_name.clone(), safe_rel)))
    };

    let mut exported = 0usize;
    let mut created_type_dirs: HashSet<PathBuf> = HashSet::new();
    let mut json_objects: Vec<Value> = Vec::with_capacity(all_objects.len());
    let title_by_id: HashMap<&str, &str> = all_objects
        .iter()
        .map(|o| (o.id.as_str(), o.title.as_str()))
        .collect();

    for obj in &all_objects {
        let type_dir = dest_dir.join(sanitize_path_segment(&obj.type_name));
        if created_type_dirs.insert(type_dir.clone()) {
            fs::create_dir_all(&type_dir)?;
        }

        let blocks = db.load_blocks(&obj.id, dek)?;
        let cover_rel = if let Some(ref cover_id) = obj.cover_media_id {
            ensure_media_copied(cover_id)?.map(|(_name, rel)| rel)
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
        md.push_str(&format!("layout: \"{}\"\n", escape_yaml_str(&obj.layout)));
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
        if let Some(ref rel) = cover_rel {
            md.push_str(&format!("cover_media: \"media/{rel}\"\n"));
        }
        if let Some(prop_map) = obj.properties.as_object() {
            let non_empty: Vec<(&String, &Value)> = prop_map
                .iter()
                .filter(|(k, v)| k.as_str() != "faviconDataUrl" && !v.is_null() && *v != "")
                .collect();
            if !non_empty.is_empty() {
                md.push_str("properties:\n");
                for (k, v) in non_empty {
                    md.push_str(&format!("  {k}: {}\n", serde_json::to_string(v).unwrap_or_default()));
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
        if let Some(ref rel) = cover_rel {
            md.push_str(&format!("![cover](../media/{rel})\n\n"));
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
                "divider" => md.push_str("---\n\n"),
                "toggle" => {
                    md.push_str(&format!("<details><summary>{txt}</summary>\n\n"));
                    if let Some(d) = b.props.get("details").and_then(|v| v.as_str()) {
                        md.push_str(d);
                        md.push('\n');
                    }
                    md.push_str("\n</details>\n\n");
                }
                "image" => {
                    if let Some(mid) = b.props.get("mediaId").and_then(|v| v.as_str())
                        && let Some((orig_name, rel)) = ensure_media_copied(mid)?
                    {
                        let cap = b
                            .props
                            .get("caption")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(&orig_name);
                        md.push_str(&format!("![{cap}](../media/{rel})\n\n"));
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
        let out_path = type_dir.join(fname);
        fs::write(out_path, md)?;

        let mut media_refs: HashMap<String, String> = HashMap::new();
        if let Some(ref cid) = obj.cover_media_id
            && let Some((_, rel)) = media_lookup.get(cid)
        {
            media_refs.insert(cid.clone(), rel.clone());
        }
        for b in &blocks {
            if let Some(mid) = b.props.get("mediaId").and_then(|v| v.as_str())
                && let Some((_, rel)) = media_lookup.get(mid)
            {
                media_refs.insert(mid.to_string(), rel.clone());
            }
        }

        json_objects.push(json!({
            "object": obj,
            "blocks": blocks,
            "tagNames": tag_names,
            "collectionNames": col_names,
            "mediaRelPaths": media_refs,
        }));
        exported += 1;
    }

    // Stream structured JSON v2 manifest directly to disk via BufWriter (no huge in-memory String)
    let manifest_path = dest_dir.join("space_export.json");
    let manifest_file = File::create(manifest_path)?;
    let writer = BufWriter::new(manifest_file);
    serde_json::to_writer_pretty(
        writer,
        &json!({
            "format": "gapacities_export",
            "version": 2,
            "exportedAt": crate::db::now_iso(),
            "objectTypes": object_types,
            "tags": tags,
            "collections": collections,
            "objects": json_objects,
        }),
    )?;

    Ok(exported)
}

/// Detached Markdown + JSON export running on a read-only WAL connection outside the global runtime mutex.
#[allow(clippy::too_many_arguments)]
pub fn export_markdown_bundle_detached(
    vault_dir: &Path,
    gen_name: &str,
    db_path: &Path,
    gen_key: &LockedKey,
    media_key: &LockedKey,
    space_id: &str,
    dest_dir: &Path,
    dek: Option<&[u8; 32]>,
) -> AppResult<usize> {
    let conn = vault_crypto::open_encrypted_connection(db_path, gen_key.as_bytes(), true)?;
    let ro_db = Database {
        conn,
        db_path: db_path.to_path_buf(),
        vault_dir: vault_dir.to_path_buf(),
        gen_name: gen_name.to_string(),
        gen_key: gen_key.clone(),
        media_key: media_key.clone(),
    };
    export_markdown_bundle(&ro_db, space_id, dest_dir, dek)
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

/// Import Markdown files (`.md`), a folder of Markdown files, or a Gapacities `space_export.json`
/// bundle into the specified space.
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
        if ext == "json" {
            return import_json_export(db, space_id, src_path, dek);
        }
        if ext == "md" || ext == "markdown" || ext == "txt" {
            let mut report = ImportBundleReport {
                imported_objects: 0,
                imported_media: 0,
                skipped: 0,
                warnings: Vec::new(),
            };
            let mut ctx = MarkdownImportContext::load(db, space_id, src_path.parent())?;
            import_single_markdown_file(
                db,
                space_id,
                src_path,
                dek,
                &mut ctx,
                &mut report,
            )?;
            return Ok(report);
        }
        return Err(AppError::Validation(
            "対応形式は .md / .markdown / space_export.json です。".into(),
        ));
    }

    // Directory: prefer space_export.json if present for lossless import, else walk all .md files!
    let manifest_path = src_path.join("space_export.json");
    if manifest_path.is_file() {
        return import_json_export(db, space_id, &manifest_path, dek);
    }

    let mut md_files = Vec::new();
    let mut visited_dirs = HashSet::new();
    collect_markdown_files(src_path, &mut md_files, &mut visited_dirs, 0)?;
    let mut report = ImportBundleReport {
        imported_objects: 0,
        imported_media: 0,
        skipped: 0,
        warnings: Vec::new(),
    };
    let mut ctx = MarkdownImportContext::load(db, space_id, Some(src_path))?;

    // Commit in batches of IMPORT_TX_BATCH_SIZE to eliminate per-file `synchronous = FULL` fsync stalls
    for chunk in md_files.chunks(IMPORT_TX_BATCH_SIZE) {
        db.conn.execute_batch("BEGIN IMMEDIATE;")?;
        for md_path in chunk {
            if let Err(e) = import_single_markdown_file(
                db,
                space_id,
                md_path,
                dek,
                &mut ctx,
                &mut report,
            ) {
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
        return Ok(()); // Prevent symlink / NTFS junction cycles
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
                .map(|n| n.starts_with('.') || n == "media")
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
        // `raw` (up to 128 MiB) dropped immediately before the import loop!
    };
    let base_dir = json_path.parent();
    let mut report = ImportBundleReport {
        imported_objects: 0,
        imported_media: 0,
        skipped: 0,
        warnings: Vec::new(),
    };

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
        .ok_or_else(|| {
            AppError::Validation("認識できない JSON エクスポート形式です。".into())
        })?;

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

            let layout = obj_val
                .get("layout")
                .and_then(|v| v.as_str())
                .filter(|l| security::validate_layout(l).is_ok())
                .map(|s| s.to_string());
            let properties = obj_val.get("properties").cloned();

            // Ensure tags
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

            // Import referenced media files (enforce MAX_MEDIA_BYTES before fs::read + consistent trimmed lookup)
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
                            let mpath = base.join("media").join(&safe_rel);
                            if let Ok(mmeta) = fs::metadata(&mpath)
                                && mmeta.is_file()
                                && mmeta.len() <= security::MAX_MEDIA_BYTES as u64
                                && let Ok(bytes) = fs::read(&mpath)
                                && let Ok(asset) = db.store_image_asset(space_id, &safe_rel, &bytes)
                            {
                                report.imported_media += 1;
                                media_rel_to_new_id.insert(safe_rel, asset.id.clone());
                                old_media_id_to_new.insert(old_mid.clone(), asset.id);
                            }
                        }
                    }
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
                    if btype == "image"
                        && let Some(old_mid) = props
                            .get("mediaId")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                        && let Some(new_mid) = old_media_id_to_new.get(&old_mid)
                        && let Some(obj_m) = props.as_object_mut()
                    {
                        obj_m.insert("mediaId".into(), Value::String(new_mid.clone()));
                    }
                    initial_blocks.push(BlockInput {
                        id: None,
                        block_type: btype.to_string(),
                        content,
                        props,
                    });
                }
            }

            // Handle daily_date uniqueness safely: don't collide with existing daily note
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

            let create_res = db.create_object_id_with_confidential(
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
                    layout,
                    daily_date: safe_daily_date,
                    properties,
                    tag_ids: if tag_ids.is_empty() { None } else { Some(tag_ids) },
                    collection_ids: None,
                    initial_blocks: if initial_blocks.is_empty() {
                        None
                    } else {
                        Some(initial_blocks)
                    },
                },
                false,
                dek,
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

    for line in body.lines() {
        let trimmed = line.trim_end();
        if let Some(fence) = trimmed.strip_prefix("```") {
            if in_code {
                blocks.push(BlockInput {
                    id: None,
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
            continue;
        }
        if in_code {
            code_lines.push(line.to_string());
            continue;
        }

        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "---" || trimmed == "***" {
            blocks.push(BlockInput {
                id: None,
                block_type: "divider".into(),
                content: String::new(),
                props: json!({}),
            });
            continue;
        }

        // First H1 becomes title if frontmatter didn't specify one
        if let Some(h1) = trimmed.strip_prefix("# ") {
            if title.is_empty() {
                title = h1.trim().to_string();
                continue;
            }
            blocks.push(BlockInput {
                id: None,
                block_type: "heading1".into(),
                content: h1.trim().to_string(),
                props: json!({}),
            });
            continue;
        }
        if let Some(h2) = trimmed.strip_prefix("## ") {
            blocks.push(BlockInput {
                id: None,
                block_type: "heading2".into(),
                content: h2.trim().to_string(),
                props: json!({}),
            });
            continue;
        }
        if let Some(h3) = trimmed.strip_prefix("### ") {
            blocks.push(BlockInput {
                id: None,
                block_type: "heading3".into(),
                content: h3.trim().to_string(),
                props: json!({}),
            });
            continue;
        }

        // Markdown local image: ![caption](path)
        if trimmed.starts_with("![")
            && trimmed.ends_with(')')
            && let Some(sep) = trimmed.find("](")
        {
            let caption = &trimmed[2..sep];
            let rel_target = &trimmed[sep + 2..trimmed.len() - 1];
            if let Some(img_path) = resolve_local_import_image(md_path, ctx.canon_root.as_deref(), rel_target)
                && let Ok(imeta) = fs::metadata(&img_path)
                && imeta.len() <= security::MAX_MEDIA_BYTES as u64
                && let Ok(bytes) = fs::read(&img_path)
            {
                let fname = img_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("imported.png");
                if let Ok(asset) = db.store_image_asset(space_id, fname, &bytes) {
                    report.imported_media += 1;
                    blocks.push(BlockInput {
                        id: None,
                        block_type: "image".into(),
                        content: String::new(),
                        props: json!({ "mediaId": asset.id, "caption": caption }),
                    });
                    continue;
                }
            }
        }

        let leading_spaces = line.chars().take_while(|c| *c == ' ').count();
        let indent = (leading_spaces / 2).min(3);
        let ltrim = trimmed.trim_start();

        if let Some(rest) = ltrim.strip_prefix("- [x] ").or_else(|| ltrim.strip_prefix("- [X] ")) {
            blocks.push(BlockInput {
                id: None,
                block_type: "todo".into(),
                content: rest.to_string(),
                props: json!({ "checked": true, "priority": "medium", "indent": indent }),
            });
        } else if let Some(rest) = ltrim.strip_prefix("- [ ] ") {
            blocks.push(BlockInput {
                id: None,
                block_type: "todo".into(),
                content: rest.to_string(),
                props: json!({ "checked": false, "priority": "medium", "indent": indent }),
            });
        } else if let Some(rest) = ltrim.strip_prefix("- ").or_else(|| ltrim.strip_prefix("* ")) {
            blocks.push(BlockInput {
                id: None,
                block_type: "bullet".into(),
                content: rest.to_string(),
                props: if indent > 0 { json!({ "indent": indent }) } else { json!({}) },
            });
        } else if let Some(rest) = strip_numbered_prefix(ltrim) {
            blocks.push(BlockInput {
                id: None,
                block_type: "numbered".into(),
                content: rest.to_string(),
                props: if indent > 0 { json!({ "indent": indent }) } else { json!({}) },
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
                        block_type: "callout".into(),
                        content: msg,
                        props: json!({ "tone": "info" }),
                    });
                }
            } else {
                blocks.push(BlockInput {
                    id: None,
                    block_type: "quote".into(),
                    content: rest.to_string(),
                    props: json!({}),
                });
            }
        } else {
            blocks.push(BlockInput {
                id: None,
                block_type: "paragraph".into(),
                content: trimmed.to_string(),
                props: json!({}),
            });
        }
    }

    if in_code && !code_lines.is_empty() {
        blocks.push(BlockInput {
            id: None,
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
            layout: fm
                .get("layout")
                .filter(|l| security::validate_layout(l).is_ok())
                .cloned(),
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
    // Match closing `---` only when it occupies its own line (avoid matching `---` inside values)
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
