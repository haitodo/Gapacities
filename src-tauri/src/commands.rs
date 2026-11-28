use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use serde_json::Value;
use tauri::{webview::Color, Emitter, Manager, State, WebviewWindow};
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::backup;
use crate::blob_store;
use crate::db::{decode_strict_utf8_text_preview, now_iso, sniff_and_stage_reader, Database};
use crate::diagnostics;
use crate::error::{AppError, AppResult};
use crate::graph;
use crate::image_sanitizer::{SanitizedImageOutput, ScopedSanitizerPool, CDR_POLICY_VERSION};
use crate::models::*;
use crate::security::{self, VaultCryptoState};
use crate::sync_primitives::HlcClock;
use crate::vault_crypto::{
    self, generate_hex_id_128, GenerationSubkeys, LockedKey, ProtectionMode, UnwrappedVaultKeys,
    VaultKeyEnvelope, GEN_DB_FILE, GEN_KEY_FILE, GEN_SUBKEYS_FILE, VAULTS_DIR_NAME,
};
use crate::weblink;
use crate::win_fs::{self, OriginZone};

const DROP_TICKET_TTL: Duration = Duration::from_secs(30);
const EXPORT_CONFIRM_TTL: Duration = Duration::from_secs(60);
const MAX_DROP_FILES_PER_BATCH: usize = 64;

struct DropTicketEntry {
    epoch: u64,
    created_at: Instant,
    paths: Vec<PathBuf>,
}

/// Bounded in-memory store for native OS file-drop tickets so raw host filesystem paths
/// are NEVER exposed to the WebView renderer.
#[derive(Default)]
pub struct DropTicketStore {
    inner: Mutex<HashMap<String, DropTicketEntry>>,
}

impl DropTicketStore {
    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.clear();
        }
    }

    pub fn issue_ticket(
        &self,
        epoch: u64,
        raw_paths: &[PathBuf],
        logical_x: f64,
        logical_y: f64,
    ) -> Option<FileDropTicketPayload> {
        let mut g = self.inner.lock().ok()?;
        g.retain(|_, v| v.created_at.elapsed() < DROP_TICKET_TTL);
        if g.len() >= 16 {
            g.clear();
        }
        let capped: Vec<PathBuf> = raw_paths
            .iter()
            .take(MAX_DROP_FILES_PER_BATCH)
            .cloned()
            .collect();
        if capped.is_empty() {
            return None;
        }
        let file_names: Vec<String> = capped
            .iter()
            .map(|p| {
                let raw = p.file_name().and_then(|n| n.to_str()).unwrap_or("file");
                win_fs::normalize_imported_display_name(raw)
            })
            .collect();
        let (_, ticket_id) = generate_hex_id_128();
        g.insert(
            ticket_id.clone(),
            DropTicketEntry {
                epoch,
                created_at: Instant::now(),
                paths: capped,
            },
        );
        Some(FileDropTicketPayload {
            ticket_id,
            file_names,
            logical_x,
            logical_y,
        })
    }

    pub fn consume_ticket(&self, ticket_id: &str, expected_epoch: u64) -> AppResult<Vec<PathBuf>> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| AppError::Io("Drop ticket mutex poisoned".into()))?;
        g.retain(|_, v| v.created_at.elapsed() < DROP_TICKET_TTL);
        let entry = g.remove(ticket_id).ok_or_else(|| {
            AppError::Validation(
                "ドロップ操作の有効期限が切れたか無効です。もう一度ドロップしてください。".into(),
            )
        })?;
        if entry.epoch != expected_epoch {
            return Err(AppError::VaultLocked);
        }
        Ok(entry.paths)
    }
}

struct PendingExportEntry {
    epoch: u64,
    created_at: Instant,
    asset_id: String,
    dest_path: PathBuf,
}

/// One-time token store for OS Save-As paths requiring explicit user security confirmation
/// (executable extensions or non-NTFS volumes lacking Mark-of-the-Web ADS).
/// Ensures WebView can NEVER inject an unapproved filesystem path!
#[derive(Default)]
pub struct PendingExportStore {
    inner: Mutex<HashMap<String, PendingExportEntry>>,
}

impl PendingExportStore {
    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.clear();
        }
    }

    pub fn insert(&self, epoch: u64, asset_id: &str, dest_path: PathBuf) -> AppResult<String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| AppError::Io("Pending export mutex poisoned".into()))?;
        g.retain(|_, v| v.created_at.elapsed() < EXPORT_CONFIRM_TTL);
        if g.len() >= 16 {
            g.clear();
        }
        let (_, token) = generate_hex_id_128();
        g.insert(
            token.clone(),
            PendingExportEntry {
                epoch,
                created_at: Instant::now(),
                asset_id: asset_id.to_string(),
                dest_path,
            },
        );
        Ok(token)
    }

    pub fn consume(
        &self,
        token: &str,
        expected_epoch: u64,
        expected_asset_id: &str,
    ) -> AppResult<PathBuf> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| AppError::Io("Pending export mutex poisoned".into()))?;
        g.retain(|_, v| v.created_at.elapsed() < EXPORT_CONFIRM_TTL);
        let entry = g.remove(token).ok_or_else(|| {
            AppError::Validation(
                "保存確認の有効期限が切れました。もう一度「名前を付けて保存」を実行してください。".into(),
            )
        })?;
        if entry.epoch != expected_epoch {
            return Err(AppError::VaultLocked);
        }
        if entry.asset_id != expected_asset_id {
            return Err(AppError::Validation("保存対象ファイルが一致しません。".into()));
        }
        Ok(entry.dest_path)
    }
}

/// Tracks in-flight blob reads/exports so GC sweeps never delete a `.gblob` mid-stream.
#[derive(Default)]
pub struct BlobLeaseTracker {
    counts: Mutex<HashMap<String, usize>>,
}

impl BlobLeaseTracker {
    pub fn acquire(self: &Arc<Self>, blob_id: &str) -> BlobLeaseGuard {
        if let Ok(mut g) = self.counts.lock() {
            *g.entry(blob_id.to_string()).or_insert(0) += 1;
        }
        BlobLeaseGuard {
            tracker: Arc::clone(self),
            blob_id: blob_id.to_string(),
        }
    }

    pub fn active_set(&self) -> HashSet<String> {
        self.counts
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default()
    }
}

pub struct BlobLeaseGuard {
    tracker: Arc<BlobLeaseTracker>,
    blob_id: String,
}

impl Drop for BlobLeaseGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.tracker.counts.lock()
            && let Some(cnt) = g.get_mut(&self.blob_id)
        {
            if *cnt <= 1 {
                g.remove(&self.blob_id);
            } else {
                *cnt -= 1;
            }
        }
    }
}

struct IngestCounterGuard {
    counter: Arc<AtomicUsize>,
}

impl IngestCounterGuard {
    fn new(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self {
            counter: Arc::clone(counter),
        }
    }
}

impl Drop for IngestCounterGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Tracks active background Weblink metadata enrichment jobs so users can cancel them
/// and vault-lock / snapshot-restore / space-delete events abort them immediately.
#[derive(Default)]
pub struct WeblinkEnrichJobs {
    inner: Mutex<HashMap<String, (String, Arc<AtomicBool>)>>,
}

impl WeblinkEnrichJobs {
    pub fn register(&self, job_id: &str, space_id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.inner.lock() {
            g.insert(job_id.to_string(), (space_id.to_string(), Arc::clone(&flag)));
        }
        flag
    }

    pub fn cancel(&self, job_id: &str) -> bool {
        if let Ok(g) = self.inner.lock()
            && let Some((_, flag)) = g.get(job_id)
        {
            flag.store(true, Ordering::SeqCst);
            return true;
        }
        false
    }

    pub fn cancel_for_space(&self, space_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.retain(|_, (sid, flag)| {
                if sid == space_id {
                    flag.store(true, Ordering::SeqCst);
                    false
                } else {
                    true
                }
            });
        }
    }

    pub fn cancel_all(&self) {
        if let Ok(mut g) = self.inner.lock() {
            for (_, flag) in g.values() {
                flag.store(true, Ordering::SeqCst);
            }
            g.clear();
        }
    }

    pub fn remove(&self, job_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.remove(job_id);
        }
    }
}

// ---------- VaultRuntime (v2) ----------

pub struct VaultRuntime {
    pub vault_dir: PathBuf,
    _lock_file: File,
    pub envelope: VaultKeyEnvelope,
    pub crypto: VaultCryptoState,
    pub hlc: Arc<HlcClock>,
    pub active_gen: Option<String>,
    pub db: Option<Database>,
    pub recovery_error: Option<String>,
}

impl VaultRuntime {
    /// Opens the encrypted local v2 vault (`vault-v2/`, acquiring exclusive `vault.lock` for process lifetime).
    pub fn open(vault_dir: &Path) -> AppResult<Self> {
        vault_crypto::validate_local_disk_path(vault_dir)?;
        fs::create_dir_all(vault_dir)?;
        fs::create_dir_all(vault_dir.join(VAULTS_DIR_NAME))?;

        let lock_path = vault_dir.join("vault.lock");
        let mut lock_file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        match lock_file.try_lock() {
            Ok(()) => {
                let _ = lock_file.set_len(0);
                let _ = writeln!(lock_file, "{}", std::process::id());
                let _ = lock_file.flush();
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(AppError::Conflict(
                    "Gapacities はすでに起動しています。多重起動によるデータベース破損を防ぐため終了します。".into(),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(AppError::Io(format!("Failed to acquire vault lock: {e}")));
            }
        }

        // Sweep orphaned crash artifacts in vault root, `vaults/`, and `staging/`
        vault_crypto::cleanup_orphaned_staging_dirs(vault_dir);
        vault_crypto::cleanup_orphaned_staging_dirs(&vault_dir.join(VAULTS_DIR_NAME));
        if let Ok(entries) = fs::read_dir(vault_dir.join(blob_store::STAGING_DIR_NAME)) {
            for e in entries.flatten() {
                let _ = fs::remove_file(e.path());
            }
        }

        if let Some(envelope) = VaultKeyEnvelope::load(vault_dir)? {
            let mut crypto = VaultCryptoState::default();
            crypto.protection_mode = envelope.protection_mode;
            crypto.auto_lock_minutes = envelope.auto_lock_minutes;
            crypto.device_id = envelope.device_id.clone();
            crypto.restore_persisted_lockout(
                envelope.failed_attempts,
                envelope.lockout_until_epoch,
            );
            let hlc = Arc::new(HlcClock::new(&envelope.device_id));

            let mut rt = Self {
                vault_dir: vault_dir.to_path_buf(),
                _lock_file: lock_file,
                envelope,
                crypto,
                hlc,
                active_gen: None,
                db: None,
                recovery_error: None,
            };

            if rt.envelope.protection_mode == ProtectionMode::Dpapi {
                match rt.envelope.unwrap_dpapi_full() {
                    Ok(keys) => {
                        rt.crypto.set_unlocked_full(keys);
                        rt.try_open_active_generation();
                    }
                    Err(e) => {
                        rt.recovery_error = Some(e.to_string());
                    }
                }
            }
            return Ok(rt);
        }

        // Brand-new v2 vault: generate 256-bit VMK, ConfDEK, NormalAttRoot, ConfAttRoot, LogicalVaultID & DeviceID
        let (logical_vault_id, vid_hex) = generate_hex_id_128();
        let (_, did_hex) = generate_hex_id_128();
        let vmk = LockedKey::random();
        let conf_dek = LockedKey::random();
        let normal_att_root = LockedKey::random();
        let conf_att_root = LockedKey::random();
        let envelope = VaultKeyEnvelope::new_dpapi_full(
            vid_hex,
            did_hex.clone(),
            &vmk,
            &conf_dek,
            &normal_att_root,
            &conf_att_root,
            15,
        )?;
        envelope.save(vault_dir)?;

        let hlc = Arc::new(HlcClock::new(&did_hex));
        let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
        let gen_name = vault_crypto::new_generation_name("live");
        let gen_key = LockedKey::random();
        let staging = TempDir::new_in(&vaults_dir)?;
        let staging_db = staging.path().join(GEN_DB_FILE);

        {
            let db = Database::open_encrypted(
                vault_dir,
                &staging_db,
                gen_name.clone(),
                gen_key.clone(),
                normal_att_root.clone(),
                conf_att_root.clone(),
                logical_vault_id,
                Arc::clone(&hlc),
                true,
            )?;
            vault_crypto::verify_sqlite_integrity(&db.conn)?;
        }

        let subkeys = GenerationSubkeys {
            logical_vault_id,
            conf_dek: conf_dek.clone(),
            normal_att_root: normal_att_root.clone(),
            conf_att_root: conf_att_root.clone(),
        };
        let wrapped_gen = vault_crypto::wrap_generation_key(&vmk, &gen_name, &gen_key)?;
        let wrapped_sub = vault_crypto::wrap_generation_subkeys(&vmk, &gen_name, &subkeys)?;
        vault_crypto::atomic_write_file(&staging.path().join(GEN_KEY_FILE), wrapped_gen.as_bytes())?;
        vault_crypto::atomic_write_file(
            &staging.path().join(GEN_SUBKEYS_FILE),
            wrapped_sub.as_bytes(),
        )?;

        let final_dir = vaults_dir.join(&gen_name);
        let staging_path = staging.keep();
        if let Err(e) = vault_crypto::rename_dir_with_retry(&staging_path, &final_dir) {
            let _ = fs::remove_dir_all(&staging_path);
            return Err(e);
        }
        vault_crypto::write_current_generation(vault_dir, &gen_name)?;

        let db = Database::open_encrypted(
            vault_dir,
            &final_dir.join(GEN_DB_FILE),
            gen_name.clone(),
            gen_key,
            normal_att_root.clone(),
            conf_att_root.clone(),
            logical_vault_id,
            Arc::clone(&hlc),
            false,
        )?;

        let mut crypto = VaultCryptoState::default();
        crypto.protection_mode = ProtectionMode::Dpapi;
        crypto.auto_lock_minutes = 15;
        crypto.set_unlocked_full(UnwrappedVaultKeys {
            vmk,
            conf_dek,
            normal_att_root,
            conf_att_root,
            logical_vault_id,
            device_id: did_hex,
        });

        Ok(Self {
            vault_dir: vault_dir.to_path_buf(),
            _lock_file: lock_file,
            envelope,
            crypto,
            hlc,
            active_gen: Some(gen_name),
            db: Some(db),
            recovery_error: None,
        })
    }

    pub fn current_subkeys(&self) -> AppResult<GenerationSubkeys> {
        let conf_dek = self.crypto.conf_key_clone().ok_or(AppError::VaultLocked)?;
        let normal_att_root = self
            .crypto
            .normal_att_root()
            .cloned()
            .ok_or(AppError::VaultLocked)?;
        let conf_att_root = self
            .crypto
            .conf_att_root()
            .cloned()
            .ok_or(AppError::VaultLocked)?;
        Ok(GenerationSubkeys {
            logical_vault_id: self.crypto.logical_vault_id,
            conf_dek,
            normal_att_root,
            conf_att_root,
        })
    }

    /// O(1) cold-boot generation open: relies on SQLite3MC page-1 Poly1305 authentication
    /// (`PRAGMA user_version == 2` inside `Database::open_encrypted`) with zero full-DB B-tree scans!
    fn try_open_active_generation(&mut self) {
        let (Some(vmk), Some(norm_root), Some(conf_root)) = (
            self.crypto.vmk().cloned(),
            self.crypto.normal_att_root().cloned(),
            self.crypto.conf_att_root().cloned(),
        ) else {
            return;
        };
        let logical_vault_id = self.crypto.logical_vault_id;
        let hlc = Arc::clone(&self.hlc);

        let res = (|| -> AppResult<(String, Database)> {
            let gen_name = vault_crypto::read_current_generation(&self.vault_dir)?
                .ok_or_else(|| {
                    AppError::Integrity(
                        "現在の保存世代（CURRENT）が見つかりません。過去のスナップショットまたは .gcap から復元してください。".into(),
                    )
                })?;
            let gen_dir = self.vault_dir.join(VAULTS_DIR_NAME).join(&gen_name);
            let key_path = gen_dir.join(GEN_KEY_FILE);
            let db_path = gen_dir.join(GEN_DB_FILE);
            if !db_path.is_file() || !key_path.is_file() {
                return Err(AppError::Integrity(
                    "アクティブな暗号化データベースが見つかりません。スナップショットから復元してください。".into(),
                ));
            }
            let wrapped = fs::read_to_string(&key_path)?;
            let gen_key = vault_crypto::unwrap_generation_key(&vmk, &gen_name, &wrapped)?;
            let db = Database::open_encrypted(
                &self.vault_dir,
                &db_path,
                gen_name.clone(),
                gen_key,
                norm_root,
                conf_root,
                logical_vault_id,
                hlc,
                false,
            )?;
            Ok((gen_name, db))
        })();

        match res {
            Ok((gen_name, db)) => {
                self.active_gen = Some(gen_name);
                self.db = Some(db);
                self.recovery_error = None;
                diagnostics::log_event("INFO", "vault", "Opened active v2 encrypted generation");
            }
            Err(e) => {
                diagnostics::log_event(
                    "ERROR",
                    "vault",
                    &format!("Entered recovery mode: {}", e.code()),
                );
                self.db = None;
                self.recovery_error = Some(e.to_string());
            }
        }
    }

    pub fn lock(&mut self) {
        self.db = None;
        self.crypto.lock();
    }

    pub fn db(&mut self) -> AppResult<&Database> {
        if self.crypto.check_idle_lock() {
            self.db = None;
        }
        self.crypto.require_unlocked()?;
        self.db.as_ref().ok_or_else(|| {
            AppError::Integrity(
                self.recovery_error
                    .clone()
                    .unwrap_or_else(|| "データベースを開けません。リカバリ画面から復元してください。".into()),
            )
        })
    }

    pub fn db_mut(&mut self) -> AppResult<&mut Database> {
        if self.crypto.check_idle_lock() {
            self.db = None;
        }
        self.crypto.require_unlocked()?;
        let err_msg = self.recovery_error.clone();
        self.db.as_mut().ok_or_else(|| {
            AppError::Integrity(err_msg.unwrap_or_else(|| {
                "データベースを開けません。リカバリ画面から復元してください。".into()
            }))
        })
    }

    /// Mutable DB handle for background workers that must NOT extend the idle auto-lock timer.
    pub fn db_mut_untouched(&mut self) -> AppResult<&mut Database> {
        if self.crypto.check_idle_lock() {
            self.db = None;
        }
        self.crypto.require_unlocked_untouched()?;
        let err_msg = self.recovery_error.clone();
        self.db.as_mut().ok_or_else(|| {
            AppError::Integrity(err_msg.unwrap_or_else(|| {
                "データベースを開けません。リカバリ画面から復元してください。".into()
            }))
        })
    }

    pub fn detached_auto_snapshot_params(
        &self,
    ) -> Option<(
        PathBuf,
        String,
        PathBuf,
        LockedKey,
        LockedKey,
        GenerationSubkeys,
    )> {
        if self.crypto.is_locked() {
            return None;
        }
        let (Some(db), Some(vmk), Some(active_gen), Ok(subkeys)) = (
            self.db.as_ref(),
            self.crypto.vmk(),
            self.active_gen.as_deref(),
            self.current_subkeys(),
        ) else {
            return None;
        };
        if !backup::needs_auto_snapshot(&self.vault_dir, Some(active_gen)) {
            return None;
        }
        Some((
            self.vault_dir.clone(),
            active_gen.to_string(),
            db.db_path.clone(),
            db.gen_key.clone(),
            vmk.clone(),
            subkeys,
        ))
    }

    fn persist_envelope(&mut self) -> AppResult<()> {
        self.envelope.failed_attempts = self.crypto.failed_attempts;
        self.envelope.lockout_until_epoch = self.crypto.lockout_until_epoch;
        self.envelope.auto_lock_minutes = self.crypto.auto_lock_minutes;
        self.envelope.updated_at = now_iso();
        self.envelope.save(&self.vault_dir)
    }

    pub fn security_status(&mut self) -> AppResult<SecurityStatus> {
        if self.crypto.check_idle_lock() {
            self.db = None;
        }
        let confidential_object_count = if let Some(db) = self.db.as_ref() {
            db.conn
                .prepare_cached(
                    "SELECT COUNT(*) FROM objects WHERE is_confidential = 1 AND deleted_at IS NULL",
                )
                .and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0)))
                .unwrap_or(0)
        } else {
            0
        };

        Ok(SecurityStatus {
            passphrase_enabled: self.crypto.protection_mode.requires_passphrase(),
            is_locked: self.crypto.is_locked(),
            auto_lock_minutes: self.crypto.auto_lock_minutes,
            failed_attempts: self.crypto.failed_attempts,
            confidential_object_count,
            wal_mode: "wal".into(),
            synchronous_mode: "FULL".into(),
            secure_delete: true,
            protection_mode: self.crypto.protection_mode.as_str().to_string(),
            db_encryption_cipher: "ChaCha20-Poly1305 + XChaCha20-STREAM".into(),
            has_recovery_key: self.envelope.has_recovery_key(),
            recovery_mode: self.recovery_error.is_some(),
            recovery_error: self.recovery_error.clone(),
        })
    }

    pub fn generate_recovery_key(&mut self) -> AppResult<Zeroizing<String>> {
        self.crypto.require_unlocked()?;
        let vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let (next_env, recovery_key) = self.envelope.with_recovery_key(&vmk)?;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;
        diagnostics::log_event("INFO", "security", "Generated offline recovery key");
        Ok(recovery_key)
    }

    pub fn change_passphrase(
        &mut self,
        current_passphrase: &str,
        new_passphrase: &str,
        auto_lock_minutes: u32,
        mode: Option<&str>,
    ) -> AppResult<SecurityStatus> {
        if !self.crypto.protection_mode.requires_passphrase() {
            return self.enable_passphrase(new_passphrase, auto_lock_minutes, mode);
        }
        self.crypto.check_rate_limit()?;
        let target_mode = match ProtectionMode::from_str_opt(mode)? {
            ProtectionMode::Dpapi => self.crypto.protection_mode,
            other => other,
        };
        let keys = match self.envelope.verify_and_unwrap_passphrase_full(current_passphrase) {
            Ok(k) => k,
            Err(AppError::AuthenticationFailed) => {
                self.record_failed_unlock();
                return Err(AppError::AuthenticationFailed);
            }
            Err(e) => return Err(e),
        };
        let next_env = self.envelope.with_passphrase(
            &keys.vmk,
            &keys.conf_dek,
            new_passphrase,
            auto_lock_minutes,
            target_mode == ProtectionMode::TwoFactor,
        )?;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;
        self.crypto.protection_mode = target_mode;
        self.crypto.auto_lock_minutes = auto_lock_minutes.min(240);
        self.apply_unlocked_keys(keys)?;
        diagnostics::log_event("INFO", "security", "Passphrase rotated cleanly");
        self.security_status()
    }

    pub fn recover_with_key(
        &mut self,
        recovery_key: &str,
        new_passphrase: Option<&str>,
        protection_mode: Option<&str>,
    ) -> AppResult<SecurityStatus> {
        self.crypto.check_rate_limit()?;
        let keys = match self.envelope.unwrap_with_recovery_key_full(recovery_key) {
            Ok(k) => k,
            Err(AppError::AuthenticationFailed) => {
                self.record_failed_unlock();
                return Err(AppError::AuthenticationFailed);
            }
            Err(e) => return Err(e),
        };
        let next_env = if let Some(new_pass) = new_passphrase.filter(|s| !s.is_empty()) {
            let target_mode = match ProtectionMode::from_str_opt(protection_mode)? {
                ProtectionMode::Dpapi => ProtectionMode::Passphrase,
                other => other,
            };
            self.envelope.with_passphrase(
                &keys.vmk,
                &keys.conf_dek,
                new_pass,
                self.crypto.auto_lock_minutes,
                target_mode == ProtectionMode::TwoFactor,
            )?
        } else {
            self.envelope.with_dpapi(&keys.vmk, &keys.conf_dek)?
        };
        let next_mode = next_env.protection_mode;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;
        self.crypto.protection_mode = next_mode;
        self.apply_unlocked_keys(keys)?;
        diagnostics::log_event("INFO", "security", "Vault recovered using offline recovery key");
        self.security_status()
    }

    pub fn enable_passphrase(
        &mut self,
        passphrase: &str,
        auto_lock_minutes: u32,
        mode: Option<&str>,
    ) -> AppResult<SecurityStatus> {
        if self.crypto.protection_mode.requires_passphrase() {
            self.crypto.require_unlocked()?;
        }
        let target_mode = match ProtectionMode::from_str_opt(mode)? {
            ProtectionMode::Dpapi => ProtectionMode::Passphrase,
            other => other,
        };
        let vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let subkeys = self.current_subkeys()?;

        let next_env = self.envelope.with_passphrase(
            &vmk,
            &subkeys.conf_dek,
            passphrase,
            auto_lock_minutes,
            target_mode == ProtectionMode::TwoFactor,
        )?;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;

        self.crypto.protection_mode = target_mode;
        self.crypto.auto_lock_minutes = auto_lock_minutes.min(240);
        self.crypto.set_unlocked_full(UnwrappedVaultKeys {
            vmk,
            conf_dek: subkeys.conf_dek,
            normal_att_root: subkeys.normal_att_root,
            conf_att_root: subkeys.conf_att_root,
            logical_vault_id: subkeys.logical_vault_id,
            device_id: self.envelope.device_id.clone(),
        });
        self.security_status()
    }

    pub fn unlock(&mut self, passphrase: &str) -> AppResult<SecurityStatus> {
        if !self.crypto.protection_mode.requires_passphrase() {
            return self.security_status();
        }
        self.crypto.check_rate_limit()?;

        match self.envelope.verify_and_unwrap_passphrase_full(passphrase) {
            Ok(keys) => {
                self.apply_unlocked_keys(keys)?;
                self.security_status()
            }
            Err(AppError::AuthenticationFailed) => {
                self.record_failed_unlock();
                Err(AppError::AuthenticationFailed)
            }
            Err(e) => Err(e),
        }
    }

    fn apply_unlocked_keys(&mut self, keys: UnwrappedVaultKeys) -> AppResult<()> {
        self.crypto.set_unlocked_full(keys);
        self.persist_envelope()?;
        if self.db.is_none() {
            self.try_open_active_generation();
        }
        Ok(())
    }

    fn record_failed_unlock(&mut self) {
        let (attempts, until) = self.crypto.record_failed_attempt();
        self.envelope.failed_attempts = attempts;
        self.envelope.lockout_until_epoch = until;
        let _ = self.persist_envelope();
    }

    pub fn disable_passphrase(&mut self, current_passphrase: &str) -> AppResult<SecurityStatus> {
        if !self.crypto.protection_mode.requires_passphrase() {
            return self.security_status();
        }
        self.crypto.check_rate_limit()?;
        let keys = match self.envelope.verify_and_unwrap_passphrase_full(current_passphrase) {
            Ok(k) => k,
            Err(AppError::AuthenticationFailed) => {
                self.record_failed_unlock();
                return Err(AppError::AuthenticationFailed);
            }
            Err(e) => return Err(e),
        };
        self.finish_disable_passphrase(keys)
    }

    fn finish_disable_passphrase(&mut self, keys: UnwrappedVaultKeys) -> AppResult<SecurityStatus> {
        let vmk = keys.vmk.clone();
        let conf_dek = keys.conf_dek.clone();
        let dek_copy = *conf_dek.as_bytes();
        self.crypto.set_unlocked_full(keys.clone());
        if self.db.is_none() {
            self.try_open_active_generation();
        }

        // Downgrade second-layer confidential objects cleanly (migrating confidential blobs to normal domain!)
        if let Some(db) = self.db.as_mut() {
            let conf_ids: Vec<String> = {
                let mut stmt = db
                    .conn
                    .prepare("SELECT id FROM objects WHERE is_confidential = 1")?;
                stmt.query_map([], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            for oid in conf_ids {
                db.set_object_confidential(&oid, false, Some(&dek_copy))?;
            }
        }

        let next_env = self.envelope.with_dpapi(&vmk, &conf_dek)?;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;

        self.crypto.protection_mode = ProtectionMode::Dpapi;
        self.crypto.set_unlocked_full(keys);
        self.security_status()
    }

    pub fn activate_generation(
        &mut self,
        new_gen: String,
        new_key: LockedKey,
        updated_subkeys: Option<GenerationSubkeys>,
    ) -> AppResult<()> {
        let vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        if let Some(sub) = updated_subkeys {
            let next_env = self.envelope.with_imported_subkeys(&vmk, &sub)?;
            next_env.save(&self.vault_dir)?;
            self.envelope = next_env;
            self.crypto.set_unlocked_full(UnwrappedVaultKeys {
                vmk,
                conf_dek: sub.conf_dek,
                normal_att_root: sub.normal_att_root,
                conf_att_root: sub.conf_att_root,
                logical_vault_id: sub.logical_vault_id,
                device_id: self.envelope.device_id.clone(),
            });
        }
        let norm_root = self
            .crypto
            .normal_att_root()
            .cloned()
            .ok_or(AppError::VaultLocked)?;
        let conf_root = self
            .crypto
            .conf_att_root()
            .cloned()
            .ok_or(AppError::VaultLocked)?;
        let logical_vault_id = self.crypto.logical_vault_id;
        let db_path = self
            .vault_dir
            .join(VAULTS_DIR_NAME)
            .join(&new_gen)
            .join(GEN_DB_FILE);

        self.db = None;
        let db = Database::open_encrypted(
            &self.vault_dir,
            &db_path,
            new_gen.clone(),
            new_key,
            norm_root,
            conf_root,
            logical_vault_id,
            Arc::clone(&self.hlc),
            false,
        )?;
        self.active_gen = Some(new_gen);
        self.db = Some(db);
        self.recovery_error = None;
        Ok(())
    }

    pub fn restore_snapshot(&mut self, gen_name: &str) -> AppResult<()> {
        self.crypto.require_unlocked()?;
        let vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let cur_sub = self.current_subkeys()?;
        let (new_gen, new_key, restored_sub) = backup::restore_snapshot_generation(
            &self.vault_dir,
            self.db.as_ref(),
            &vmk,
            &cur_sub,
            gen_name,
        )?;
        diagnostics::log_event("INFO", "backup", "Restored snapshot generation");
        self.activate_generation(new_gen, new_key, restored_sub)
    }

    pub fn activate_staged_gcap_import(&mut self, staged: backup::StagedGcapImport) -> AppResult<()> {
        let (vmk, current_sub_opt, minted_recovery) = if let Some(existing_vmk) =
            self.crypto.vmk().cloned()
        {
            (existing_vmk, self.current_subkeys().ok(), false)
        } else if self.recovery_error.is_some() && !self.crypto.protection_mode.requires_passphrase()
        {
            (LockedKey::random(), None, true)
        } else {
            self.crypto.require_unlocked()?;
            let existing_vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
            (existing_vmk, self.current_subkeys().ok(), false)
        };

        let (new_gen, new_key, imported_sub) = backup::activate_staged_gcap(
            &self.vault_dir,
            self.db.as_ref(),
            &vmk,
            current_sub_opt.as_ref(),
            staged,
        )?;

        if minted_recovery {
            let vid_hex = security::bytes_to_hex(&imported_sub.logical_vault_id);
            let did_hex = if self.envelope.device_id.len() == 32 {
                self.envelope.device_id.clone()
            } else {
                generate_hex_id_128().1
            };
            let fresh_env = VaultKeyEnvelope::new_dpapi_full(
                vid_hex,
                did_hex.clone(),
                &vmk,
                &imported_sub.conf_dek,
                &imported_sub.normal_att_root,
                &imported_sub.conf_att_root,
                self.crypto.auto_lock_minutes,
            )?;
            fresh_env.save(&self.vault_dir)?;
            self.envelope = fresh_env;
            self.crypto.set_unlocked_full(UnwrappedVaultKeys {
                vmk,
                conf_dek: imported_sub.conf_dek.clone(),
                normal_att_root: imported_sub.normal_att_root.clone(),
                conf_att_root: imported_sub.conf_att_root.clone(),
                logical_vault_id: imported_sub.logical_vault_id,
                device_id: did_hex,
            });
            self.activate_generation(new_gen, new_key, None)
        } else {
            diagnostics::log_event("INFO", "backup", "Activated staged .gcap v6 import");
            self.activate_generation(new_gen, new_key, Some(imported_sub))
        }
    }

    pub fn import_encrypted_vault(&mut self, src_path: &Path, passphrase: &str) -> AppResult<()> {
        let staged = backup::stage_decrypted_gcap(&self.vault_dir, src_path, passphrase)?;
        self.activate_staged_gcap_import(staged)
    }
}

/// Small pool of WAL read-only encrypted SQLite connections keyed by active generation.
#[derive(Default)]
pub struct ReadPool {
    pub gen_name: Option<String>,
    pub conns: Vec<Database>,
}

impl ReadPool {
    pub fn clear(&mut self) {
        self.gen_name = None;
        self.conns.clear();
    }
}

pub enum RuntimeInitState {
    Initializing,
    Ready,
    Failed(String),
}

pub struct AppState {
    pub app_data_dir: PathBuf,
    pub vault_dir: PathBuf,
    pub inner: Arc<Mutex<Option<VaultRuntime>>>,
    pub read_pool: Arc<Mutex<ReadPool>>,
    pub sanitizer_pool: Arc<ScopedSanitizerPool>,
    pub drop_tickets: Arc<DropTicketStore>,
    pub pending_exports: Arc<PendingExportStore>,
    pub blob_leases: Arc<BlobLeaseTracker>,
    pub active_ingest_count: Arc<AtomicUsize>,
    pub weblink_enrich_jobs: Arc<WeblinkEnrichJobs>,
    pub init_gate: Arc<(Mutex<RuntimeInitState>, Condvar)>,
    pub first_presentation: Mutex<Option<mpsc::Sender<()>>>,
    pub window_state: Arc<crate::window_state::WindowStateController>,
}

const UI_THEME_FILE: &str = "ui_theme.txt";

pub fn theme_background_color(theme: &str) -> Color {
    match theme {
        "light" => Color(250, 250, 249, 255),
        "light-dimmed" => Color(240, 240, 238, 255),
        "dark" => Color(13, 13, 16, 255),
        _ => Color(26, 26, 29, 255),
    }
}

pub fn read_saved_theme_color(app_data_dir: &Path) -> Color {
    let saved = fs::read_to_string(app_data_dir.join(UI_THEME_FILE)).unwrap_or_default();
    theme_background_color(saved.trim())
}

#[cfg(target_os = "windows")]
pub fn set_dwm_flag(window: &WebviewWindow, attribute: i32, enabled: bool) -> bool {
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
    let Ok(hwnd) = window.hwnd() else {
        return false;
    };
    let flag = i32::from(enabled);
    unsafe {
        DwmSetWindowAttribute(
            hwnd.0,
            attribute as u32,
            (&raw const flag).cast(),
            std::mem::size_of_val(&flag) as u32,
        ) >= 0
    }
}

#[cfg(not(target_os = "windows"))]
pub fn set_dwm_flag(_window: &WebviewWindow, _attribute: i32, _enabled: bool) -> bool {
    false
}

pub fn reveal_window(window: &WebviewWindow) -> tauri::Result<()> {
    window.show()?;
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DWMWA_TRANSITIONS_FORCEDISABLED};
        set_dwm_flag(window, DWMWA_CLOAK, false);
        set_dwm_flag(window, DWMWA_TRANSITIONS_FORCEDISABLED, false);
    }
    if let Some(app_state) = window.try_state::<AppState>() {
        app_state.window_state.enable_tracking();
    }
    Ok(())
}

pub fn wait_for_runtime_init(init_gate: &(Mutex<RuntimeInitState>, Condvar)) -> AppResult<()> {
    let (lock, cvar) = init_gate;
    let mut state = lock
        .lock()
        .map_err(|_| AppError::Database("Init gate lock poisoned".into()))?;
    while matches!(*state, RuntimeInitState::Initializing) {
        state = cvar
            .wait(state)
            .map_err(|_| AppError::Database("Init gate wait poisoned".into()))?;
    }
    match &*state {
        RuntimeInitState::Ready => Ok(()),
        RuntimeInitState::Failed(msg) => Err(AppError::Io(msg.clone())),
        RuntimeInitState::Initializing => unreachable!(),
    }
}

async fn run_blocking<T, F>(state: &State<'_, AppState>, f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&mut VaultRuntime) -> AppResult<T> + Send + 'static,
{
    let arc = Arc::clone(&state.inner);
    let pool = Arc::clone(&state.read_pool);
    let san = Arc::clone(&state.sanitizer_pool);
    let tickets = Arc::clone(&state.drop_tickets);
    let exports = Arc::clone(&state.pending_exports);
    let enrich_jobs = Arc::clone(&state.weblink_enrich_jobs);
    let gate = Arc::clone(&state.init_gate);
    tauri::async_runtime::spawn_blocking(move || {
        wait_for_runtime_init(&gate)?;
        let mut guard = arc
            .lock()
            .map_err(|_| AppError::Database("State lock poisoned".into()))?;
        let rt = guard
            .as_mut()
            .ok_or_else(|| AppError::Database("Vault runtime unavailable".into()))?;
        let was_locked = rt.crypto.is_locked();
        let res = f(rt);
        if !was_locked && rt.crypto.is_locked() {
            if let Ok(mut rp) = pool.lock() {
                rp.clear();
            }
            san.kill_all();
            tickets.clear();
            exports.clear();
            enrich_jobs.cancel_all();
        }
        res
    })
    .await
    .map_err(|e| AppError::Io(format!("Background worker failed: {e}")))?
}

/// Execute a read-only database query on a pooled WAL read-only connection without holding `AppState.inner`!
async fn run_read_query<T, F>(state: &State<'_, AppState>, f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Database, Option<&[u8; 32]>, Arc<AtomicU64>, u64) -> AppResult<T> + Send + 'static,
{
    let arc = Arc::clone(&state.inner);
    let pool = Arc::clone(&state.read_pool);
    let san = Arc::clone(&state.sanitizer_pool);
    let gate = Arc::clone(&state.init_gate);
    tauri::async_runtime::spawn_blocking(move || {
        wait_for_runtime_init(&gate)?;
        let (
            vault_dir,
            gen_name,
            db_path,
            gen_key,
            norm_root,
            conf_root,
            logical_vault_id,
            hlc,
            dek,
            epoch_arc,
            expected_epoch,
        ) = {
            let mut guard = arc
                .lock()
                .map_err(|_| AppError::Database("State lock poisoned".into()))?;
            let rt = guard
                .as_mut()
                .ok_or_else(|| AppError::Database("Vault runtime unavailable".into()))?;
            if rt.crypto.check_idle_lock() {
                rt.db = None;
                if let Ok(mut rp) = pool.lock() {
                    rp.clear();
                }
                san.kill_all();
            }
            rt.crypto.require_unlocked()?;
            let db = rt.db.as_ref().ok_or_else(|| {
                AppError::Integrity(
                    rt.recovery_error
                        .clone()
                        .unwrap_or_else(|| "データベースを開けません。リカバリ画面から復元してください。".into()),
                )
            })?;
            let ep_arc = Arc::clone(&rt.crypto.session_epoch);
            let ep_val = rt.crypto.current_epoch();
            (
                rt.vault_dir.clone(),
                db.gen_name.clone(),
                db.db_path.clone(),
                db.gen_key.clone(),
                db.normal_att_root.clone(),
                db.conf_att_root.clone(),
                db.logical_vault_id,
                Arc::clone(&db.hlc),
                rt.crypto.dek().copied(),
                ep_arc,
                ep_val,
            )
        };

        let ro_db = {
            let mut rp = pool
                .lock()
                .map_err(|_| AppError::Database("Read pool lock poisoned".into()))?;
            if rp.gen_name.as_deref() != Some(gen_name.as_str()) {
                rp.clear();
                rp.gen_name = Some(gen_name.clone());
            }
            rp.conns.pop()
        };
        let ro_db = match ro_db {
            Some(mut db) => {
                db.normal_att_root = norm_root;
                db.conf_att_root = conf_root;
                db.logical_vault_id = logical_vault_id;
                db
            }
            None => {
                let conn =
                    vault_crypto::open_encrypted_connection(&db_path, gen_key.as_bytes(), true)?;
                Database {
                    conn,
                    db_path,
                    vault_dir,
                    gen_name: gen_name.clone(),
                    gen_key,
                    normal_att_root: norm_root,
                    conf_att_root: conf_root,
                    logical_vault_id,
                    hlc,
                }
            }
        };

        let result = f(&ro_db, dek.as_ref(), Arc::clone(&epoch_arc), expected_epoch);

        if epoch_arc.load(Ordering::SeqCst) == expected_epoch
            && let Ok(mut rp) = pool.lock()
            && rp.gen_name.as_deref() == Some(gen_name.as_str())
            && rp.conns.len() < 3
        {
            rp.conns.push(ro_db);
        }
        result
    })
    .await
    .map_err(|e| AppError::Io(format!("Read worker failed: {e}")))?
}

async fn spawn_io<T, F>(f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> AppResult<T> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| AppError::Io(format!("Background I/O task failed: {e}")))?
}

// ---------- Startup Presentation, Theme & Single-Roundtrip Boot ----------

#[tauri::command]
pub fn present_window(window: WebviewWindow, state: State<'_, AppState>) -> AppResult<()> {
    reveal_window(&window).map_err(|e| AppError::Io(e.to_string()))?;
    if let Ok(mut tx_slot) = state.first_presentation.lock()
        && let Some(tx) = tx_slot.take()
    {
        let _ = tx.send(());
    }
    let _ = window.set_focus();
    Ok(())
}

#[tauri::command]
pub fn set_window_theme(
    window: WebviewWindow,
    state: State<'_, AppState>,
    theme: String,
) -> AppResult<()> {
    let valid = matches!(
        theme.as_str(),
        "light" | "light-dimmed" | "dark" | "dark-dimmed"
    );
    if !valid {
        return Err(AppError::Validation("不正なテーマ指定です。".into()));
    }
    let _ = window.set_background_color(Some(theme_background_color(&theme)));
    let _ = fs::create_dir_all(&state.app_data_dir);
    let _ = fs::write(state.app_data_dir.join(UI_THEME_FILE), theme.as_bytes());
    Ok(())
}

#[tauri::command]
pub async fn boot_workspace(
    state: State<'_, AppState>,
    space_id: Option<String>,
) -> AppResult<WorkspaceBootPayload> {
    run_blocking(&state, move |rt| {
        let security = rt.security_status()?;
        if security.is_locked || security.recovery_mode {
            return Ok(WorkspaceBootPayload {
                security,
                bootstrap: None,
                initial_object: None,
            });
        }
        let dek = rt.crypto.dek().copied();
        let db = rt.db()?;
        let bootstrap = db.get_bootstrap(space_id.as_deref(), dek.as_ref())?;
        let initial_object = bootstrap
            .pinned_objects
            .first()
            .and_then(|obj| db.get_object_detail(&obj.id, dek.as_ref()).ok());
        Ok(WorkspaceBootPayload {
            security,
            bootstrap: Some(bootstrap),
            initial_object,
        })
    })
    .await
}

// ---------- Security & Session Commands ----------

#[tauri::command]
pub async fn get_security_status(state: State<'_, AppState>) -> AppResult<SecurityStatus> {
    run_blocking(&state, |rt| rt.security_status()).await
}

#[tauri::command]
pub async fn enable_passphrase(
    state: State<'_, AppState>,
    passphrase: String,
    auto_lock_minutes: u32,
    protection_mode: Option<String>,
) -> AppResult<SecurityStatus> {
    let passphrase = Zeroizing::new(passphrase);
    let target_mode = match ProtectionMode::from_str_opt(protection_mode.as_deref())? {
        ProtectionMode::Dpapi => ProtectionMode::Passphrase,
        other => other,
    };
    let (envelope_snap, vmk, subkeys, did) = run_blocking(&state, |rt| {
        if rt.crypto.protection_mode.requires_passphrase() {
            rt.crypto.require_unlocked()?;
        }
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let subkeys = rt.current_subkeys()?;
        Ok((rt.envelope.clone(), vmk, subkeys, rt.envelope.device_id.clone()))
    })
    .await?;

    let vmk_for_kdf = vmk.clone();
    let conf_for_kdf = subkeys.conf_dek.clone();
    let next_env = spawn_io(move || {
        envelope_snap.with_passphrase(
            &vmk_for_kdf,
            &conf_for_kdf,
            &passphrase,
            auto_lock_minutes,
            target_mode == ProtectionMode::TwoFactor,
        )
    })
    .await?;

    run_blocking(&state, move |rt| {
        if rt.crypto.protection_mode.requires_passphrase() {
            rt.crypto.require_unlocked()?;
        }
        next_env.save(&rt.vault_dir)?;
        rt.envelope = next_env;
        rt.crypto.protection_mode = target_mode;
        rt.crypto.auto_lock_minutes = auto_lock_minutes.min(240);
        rt.crypto.set_unlocked_full(UnwrappedVaultKeys {
            vmk,
            conf_dek: subkeys.conf_dek,
            normal_att_root: subkeys.normal_att_root,
            conf_att_root: subkeys.conf_att_root,
            logical_vault_id: subkeys.logical_vault_id,
            device_id: did,
        });
        rt.security_status()
    })
    .await
}

#[tauri::command]
pub async fn unlock_vault(
    state: State<'_, AppState>,
    passphrase: String,
) -> AppResult<SecurityStatus> {
    let passphrase = Zeroizing::new(passphrase);
    let envelope_opt = run_blocking(&state, |rt| {
        if !rt.crypto.protection_mode.requires_passphrase() {
            return Ok(None);
        }
        rt.crypto.check_rate_limit()?;
        Ok(Some(rt.envelope.clone()))
    })
    .await?;

    let Some(envelope_snap) = envelope_opt else {
        return run_blocking(&state, |rt| rt.security_status()).await;
    };

    let unwrap_res =
        spawn_io(move || Ok(envelope_snap.verify_and_unwrap_passphrase_full(&passphrase))).await?;

    run_blocking(&state, move |rt| match unwrap_res {
        Ok(keys) => {
            rt.apply_unlocked_keys(keys)?;
            rt.security_status()
        }
        Err(AppError::AuthenticationFailed) => {
            rt.record_failed_unlock();
            Err(AppError::AuthenticationFailed)
        }
        Err(e) => Err(e),
    })
    .await
}

#[tauri::command]
pub async fn lock_vault(state: State<'_, AppState>) -> AppResult<SecurityStatus> {
    let pool = Arc::clone(&state.read_pool);
    let san = Arc::clone(&state.sanitizer_pool);
    let tickets = Arc::clone(&state.drop_tickets);
    let exports = Arc::clone(&state.pending_exports);
    let enrich_jobs = Arc::clone(&state.weblink_enrich_jobs);
    run_blocking(&state, move |rt| {
        if let Ok(mut rp) = pool.lock() {
            rp.clear();
        }
        san.kill_all();
        tickets.clear();
        exports.clear();
        enrich_jobs.cancel_all();
        rt.lock();
        rt.security_status()
    })
    .await
}

#[tauri::command]
pub async fn disable_passphrase(
    state: State<'_, AppState>,
    current_passphrase: String,
) -> AppResult<SecurityStatus> {
    let current_passphrase = Zeroizing::new(current_passphrase);
    let envelope_opt = run_blocking(&state, |rt| {
        if !rt.crypto.protection_mode.requires_passphrase() {
            return Ok(None);
        }
        rt.crypto.check_rate_limit()?;
        Ok(Some(rt.envelope.clone()))
    })
    .await?;

    let Some(envelope_snap) = envelope_opt else {
        return run_blocking(&state, |rt| rt.security_status()).await;
    };

    let unwrap_res =
        spawn_io(move || Ok(envelope_snap.verify_and_unwrap_passphrase_full(&current_passphrase)))
            .await?;

    run_blocking(&state, move |rt| match unwrap_res {
        Ok(keys) => rt.finish_disable_passphrase(keys),
        Err(AppError::AuthenticationFailed) => {
            rt.record_failed_unlock();
            Err(AppError::AuthenticationFailed)
        }
        Err(e) => Err(e),
    })
    .await
}

#[tauri::command]
pub async fn update_auto_lock_minutes(
    state: State<'_, AppState>,
    minutes: u32,
) -> AppResult<SecurityStatus> {
    run_blocking(&state, move |rt| {
        rt.crypto.require_unlocked()?;
        rt.crypto.auto_lock_minutes = minutes.min(240);
        rt.persist_envelope()?;
        rt.security_status()
    })
    .await
}

#[tauri::command]
pub async fn change_passphrase(
    state: State<'_, AppState>,
    current_passphrase: String,
    new_passphrase: String,
    auto_lock_minutes: u32,
    protection_mode: Option<String>,
) -> AppResult<SecurityStatus> {
    let current_passphrase = Zeroizing::new(current_passphrase);
    let new_passphrase = Zeroizing::new(new_passphrase);
    security::validate_passphrase_strength(&new_passphrase)?;

    let (envelope_snap, target_mode) = run_blocking(&state, move |rt| {
        if !rt.crypto.protection_mode.requires_passphrase() {
            return Err(AppError::Validation(
                "パスフレーズ保護が有効になっていません。".into(),
            ));
        }
        rt.crypto.check_rate_limit()?;
        let target = match ProtectionMode::from_str_opt(protection_mode.as_deref())? {
            ProtectionMode::Dpapi => rt.crypto.protection_mode,
            other => other,
        };
        Ok((rt.envelope.clone(), target))
    })
    .await?;

    let kdf_result = spawn_io(move || {
        match envelope_snap.verify_and_unwrap_passphrase_full(&current_passphrase) {
            Ok(keys) => {
                let next_env = envelope_snap.with_passphrase(
                    &keys.vmk,
                    &keys.conf_dek,
                    &new_passphrase,
                    auto_lock_minutes,
                    target_mode == ProtectionMode::TwoFactor,
                )?;
                Ok(Ok((next_env, keys)))
            }
            Err(AppError::AuthenticationFailed) => Ok(Err(AppError::AuthenticationFailed)),
            Err(e) => Err(e),
        }
    })
    .await?;

    run_blocking(&state, move |rt| match kdf_result {
        Ok((next_env, keys)) => {
            next_env.save(&rt.vault_dir)?;
            rt.envelope = next_env;
            rt.crypto.protection_mode = target_mode;
            rt.crypto.auto_lock_minutes = auto_lock_minutes.min(240);
            rt.apply_unlocked_keys(keys)?;
            diagnostics::log_event("INFO", "security", "Passphrase changed");
            rt.security_status()
        }
        Err(AppError::AuthenticationFailed) => {
            rt.record_failed_unlock();
            Err(AppError::AuthenticationFailed)
        }
        Err(e) => Err(e),
    })
    .await
}

#[tauri::command]
pub async fn generate_recovery_key(state: State<'_, AppState>) -> AppResult<String> {
    let key = run_blocking(&state, |rt| rt.generate_recovery_key()).await?;
    Ok(key.as_str().to_string())
}

#[tauri::command]
pub async fn recover_vault_with_key(
    state: State<'_, AppState>,
    recovery_key: String,
    new_passphrase: Option<String>,
    protection_mode: Option<String>,
) -> AppResult<SecurityStatus> {
    let recovery_key = Zeroizing::new(recovery_key);
    let new_passphrase = new_passphrase
        .filter(|s| !s.is_empty())
        .map(Zeroizing::new);
    if let Some(ref np) = new_passphrase {
        security::validate_passphrase_strength(np)?;
    }

    let (envelope_snap, auto_lock_minutes) = run_blocking(&state, |rt| {
        rt.crypto.check_rate_limit()?;
        Ok((rt.envelope.clone(), rt.crypto.auto_lock_minutes))
    })
    .await?;

    let target_mode_opt = protection_mode.clone();
    let rec_result = spawn_io(move || {
        match envelope_snap.unwrap_with_recovery_key_full(&recovery_key) {
            Ok(keys) => {
                let next_env = if let Some(ref np) = new_passphrase {
                    let target_mode = match ProtectionMode::from_str_opt(target_mode_opt.as_deref())? {
                        ProtectionMode::Dpapi => ProtectionMode::Passphrase,
                        other => other,
                    };
                    envelope_snap.with_passphrase(
                        &keys.vmk,
                        &keys.conf_dek,
                        np,
                        auto_lock_minutes,
                        target_mode == ProtectionMode::TwoFactor,
                    )?
                } else {
                    envelope_snap.with_dpapi(&keys.vmk, &keys.conf_dek)?
                };
                Ok(Ok((next_env, keys)))
            }
            Err(AppError::AuthenticationFailed) => Ok(Err(AppError::AuthenticationFailed)),
            Err(e) => Err(e),
        }
    })
    .await?;

    let pool = Arc::clone(&state.read_pool);
    run_blocking(&state, move |rt| match rec_result {
        Ok((next_env, keys)) => {
            if let Ok(mut rp) = pool.lock() {
                rp.clear();
            }
            let next_mode = next_env.protection_mode;
            next_env.save(&rt.vault_dir)?;
            rt.envelope = next_env;
            rt.crypto.protection_mode = next_mode;
            rt.apply_unlocked_keys(keys)?;
            diagnostics::log_event("INFO", "security", "Vault recovered via recovery key");
            rt.security_status()
        }
        Err(AppError::AuthenticationFailed) => {
            rt.record_failed_unlock();
            Err(AppError::AuthenticationFailed)
        }
        Err(e) => Err(e),
    })
    .await
}

#[tauri::command]
pub async fn set_app_setting(
    state: State<'_, AppState>,
    key: String,
    value: Value,
) -> AppResult<()> {
    run_blocking(&state, move |rt| rt.db()?.set_app_setting(&key, value)).await
}

#[tauri::command]
pub async fn update_object_type_ui_config(
    state: State<'_, AppState>,
    type_id: String,
    ui_config: Value,
) -> AppResult<()> {
    run_blocking(&state, move |rt| {
        rt.db()?.update_object_type_ui_config(&type_id, ui_config)
    })
    .await
}

#[tauri::command]
pub async fn update_object_type_layout(
    state: State<'_, AppState>,
    type_id: String,
    layout: String,
) -> AppResult<()> {
    run_blocking(&state, move |rt| {
        rt.db()?.update_object_type_layout(&type_id, &layout)
    })
    .await
}

// ---------- Space & Bootstrap ----------

#[tauri::command]
pub async fn get_bootstrap(
    state: State<'_, AppState>,
    space_id: Option<String>,
) -> AppResult<SpaceBootstrap> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        let db = rt.db()?;
        db.get_bootstrap(space_id.as_deref(), dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn get_space_dashboard(
    state: State<'_, AppState>,
    space_id: String,
    today_override: Option<String>,
) -> AppResult<SpaceDashboard> {
    run_read_query(&state, move |db, dek, _, _| {
        db.get_space_dashboard(&space_id, today_override.as_deref(), dek)
    })
    .await
}

#[tauri::command]
pub async fn create_space(
    state: State<'_, AppState>,
    input: CreateSpaceInput,
) -> AppResult<Space> {
    run_blocking(&state, move |rt| rt.db_mut()?.create_space(input)).await
}

#[tauri::command]
pub async fn update_space(
    state: State<'_, AppState>,
    input: UpdateSpaceInput,
) -> AppResult<Space> {
    run_blocking(&state, move |rt| rt.db_mut()?.update_space(input)).await
}

#[tauri::command]
pub async fn get_space_deletion_summary(
    state: State<'_, AppState>,
    space_id: String,
) -> AppResult<SpaceDeletionSummary> {
    run_read_query(&state, move |db, _, _, _| {
        db.get_space_deletion_summary(&space_id)
    })
    .await
}

#[tauri::command]
pub async fn delete_space(
    state: State<'_, AppState>,
    input: DeleteSpaceInput,
) -> AppResult<DeleteSpaceResult> {
    let leases = Arc::clone(&state.blob_leases);
    let enrich_jobs = Arc::clone(&state.weblink_enrich_jobs);
    run_blocking(&state, move |rt| {
        let target_space_id = input.space_id.trim().to_string();
        enrich_jobs.cancel_for_space(&target_space_id);
        let vmk = rt.crypto.vmk().cloned();
        let active_gen = rt.active_gen.clone();
        let retained = vmk.as_ref().and_then(|v| {
            backup::collect_snapshot_retained_blobs(&rt.vault_dir, active_gen.as_deref(), v).ok()
        });
        let active_leased = leases.active_set();
        rt.db_mut()?
            .delete_space(input, retained.as_ref(), &active_leased)
    })
    .await
}

// ---------- Object Types ----------

#[tauri::command]
pub async fn upsert_object_type(
    state: State<'_, AppState>,
    input: UpsertObjectTypeInput,
) -> AppResult<ObjectType> {
    run_blocking(&state, move |rt| rt.db_mut()?.upsert_object_type(input)).await
}

#[tauri::command]
pub async fn delete_object_type(
    state: State<'_, AppState>,
    space_id: String,
    type_id: String,
) -> AppResult<()> {
    run_blocking(&state, move |rt| rt.db_mut()?.delete_object_type(&space_id, &type_id)).await
}

#[tauri::command]
pub async fn reorder_object_types(
    state: State<'_, AppState>,
    space_id: String,
    ordered_type_ids: Vec<String>,
) -> AppResult<Vec<ObjectType>> {
    run_blocking(&state, move |rt| {
        rt.db_mut()?.reorder_object_types(&space_id, &ordered_type_ids)
    })
    .await
}

// ---------- Objects & Blocks ----------

#[tauri::command]
pub async fn list_objects(
    state: State<'_, AppState>,
    filter: ListObjectsFilter,
) -> AppResult<Vec<ObjectSummary>> {
    run_read_query(&state, move |db, dek, _, _| db.list_objects(filter, dek)).await
}

#[tauri::command]
pub async fn get_object_detail(
    state: State<'_, AppState>,
    object_id: String,
) -> AppResult<ObjectDetail> {
    run_read_query(&state, move |db, dek, _, _| {
        db.get_object_detail(&object_id, dek)
    })
    .await
}

#[tauri::command]
pub async fn create_object(
    state: State<'_, AppState>,
    input: CreateObjectInput,
    skip_default_template: Option<bool>,
    wide_mode: Option<bool>,
    pinned: Option<bool>,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.create_object_with_initial_state(
            input,
            false,
            skip_default_template.unwrap_or(false),
            wide_mode.unwrap_or(false),
            pinned.unwrap_or(false),
            dek.as_ref(),
        )
    })
    .await
}

#[tauri::command]
pub async fn preview_object_draft(
    state: State<'_, AppState>,
    input: PreviewObjectDraftInput,
) -> AppResult<ObjectDraftPreview> {
    run_read_query(&state, move |db, _, _, _| db.preview_object_draft(input)).await
}

#[tauri::command]
pub async fn update_object_meta(
    state: State<'_, AppState>,
    input: UpdateObjectMetaInput,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.update_object_meta(input, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn duplicate_object(
    state: State<'_, AppState>,
    object_id: String,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.duplicate_object(&object_id, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn save_object_blocks(
    state: State<'_, AppState>,
    object_id: String,
    blocks: Vec<BlockInput>,
    expected_revision: Option<i64>,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?
            .save_object_blocks_detail(&object_id, blocks, expected_revision, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn set_object_confidential(
    state: State<'_, AppState>,
    object_id: String,
    confidential: bool,
) -> AppResult<ObjectDetail> {
    let san = Arc::clone(&state.sanitizer_pool);
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        let res = rt
            .db_mut()?
            .set_object_confidential(&object_id, confidential, dek.as_ref());
        // Kill warm CDR worker on confidentiality domain transition
        san.kill_all();
        res
    })
    .await
}

#[tauri::command]
pub async fn soft_delete_object(state: State<'_, AppState>, object_id: String) -> AppResult<()> {
    run_blocking(&state, move |rt| rt.db_mut()?.soft_delete_object(&object_id)).await
}

#[tauri::command]
pub async fn restore_object(state: State<'_, AppState>, object_id: String) -> AppResult<()> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.restore_object(&object_id, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn purge_object(state: State<'_, AppState>, object_id: String) -> AppResult<()> {
    let leases = Arc::clone(&state.blob_leases);
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        let vmk = rt.crypto.vmk().cloned();
        let active_gen = rt.active_gen.clone();
        rt.db_mut()?.purge_object(&object_id, dek.as_ref())?;
        // Opportunistically sweep GC candidates if snapshot manifests can be verified cleanly
        if let Some(ref v) = vmk
            && let Ok(retained) =
                backup::collect_snapshot_retained_blobs(&rt.vault_dir, active_gen.as_deref(), v)
        {
            let active_leased = leases.active_set();
            let _ = rt.db_mut()?.run_gc_sweep(&retained, &active_leased);
        }
        Ok(())
    })
    .await
}

// ---------- Object Revision History & Templates ----------

#[tauri::command]
pub async fn list_object_revisions(
    state: State<'_, AppState>,
    object_id: String,
) -> AppResult<Vec<ObjectRevision>> {
    run_read_query(&state, move |db, dek, _, _| {
        db.list_object_revisions(&object_id, dek)
    })
    .await
}

#[tauri::command]
pub async fn restore_object_revision(
    state: State<'_, AppState>,
    object_id: String,
    revision_id: String,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?
            .restore_object_revision(&object_id, &revision_id, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn dismiss_conflict_revisions(
    state: State<'_, AppState>,
    object_id: String,
) -> AppResult<()> {
    run_blocking(&state, move |rt| {
        rt.db_mut()?.dismiss_conflict_revisions(&object_id)
    })
    .await
}

#[tauri::command]
pub async fn list_templates(
    state: State<'_, AppState>,
    space_id: String,
    type_id: Option<String>,
) -> AppResult<Vec<ObjectTemplate>> {
    run_read_query(&state, move |db, _, _, _| {
        db.list_templates(&space_id, type_id.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn get_template(
    state: State<'_, AppState>,
    template_id: String,
) -> AppResult<ObjectTemplate> {
    run_read_query(&state, move |db, _, _, _| db.get_template(&template_id)).await
}

#[tauri::command]
pub async fn upsert_template(
    state: State<'_, AppState>,
    input: UpsertTemplateInput,
) -> AppResult<ObjectTemplate> {
    run_blocking(&state, move |rt| rt.db_mut()?.upsert_template(input)).await
}

#[tauri::command]
pub async fn update_template_meta(
    state: State<'_, AppState>,
    input: UpdateTemplateMetaInput,
) -> AppResult<ObjectTemplate> {
    run_blocking(&state, move |rt| rt.db_mut()?.update_template_meta(input)).await
}

#[tauri::command]
pub async fn save_template_blocks(
    state: State<'_, AppState>,
    template_id: String,
    blocks: Vec<BlockInput>,
) -> AppResult<ObjectTemplate> {
    run_blocking(&state, move |rt| {
        rt.db_mut()?.save_template_blocks(&template_id, blocks)
    })
    .await
}

#[tauri::command]
pub async fn duplicate_template(
    state: State<'_, AppState>,
    template_id: String,
) -> AppResult<ObjectTemplate> {
    run_blocking(&state, move |rt| rt.db_mut()?.duplicate_template(&template_id)).await
}

#[tauri::command]
pub async fn set_default_template(
    state: State<'_, AppState>,
    space_id: String,
    type_id: String,
    template_id: Option<String>,
) -> AppResult<ObjectType> {
    run_blocking(&state, move |rt| {
        rt.db_mut()?
            .set_default_template(&space_id, &type_id, template_id.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn delete_template(state: State<'_, AppState>, template_id: String) -> AppResult<()> {
    run_blocking(&state, move |rt| rt.db_mut()?.delete_template(&template_id)).await
}

#[tauri::command]
pub async fn save_object_as_template(
    state: State<'_, AppState>,
    input: SaveObjectAsTemplateInput,
) -> AppResult<ObjectTemplate> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.save_object_as_template(input, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn create_object_from_template(
    state: State<'_, AppState>,
    template_id: String,
    title_override: Option<String>,
    daily_date: Option<String>,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?
            .create_object_from_template(&template_id, title_override, daily_date, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn apply_template_to_object(
    state: State<'_, AppState>,
    input: ApplyTemplateInput,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.apply_template_to_object(input, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn expand_template_for_editor(
    state: State<'_, AppState>,
    object_id: Option<String>,
    template_id: String,
) -> AppResult<ExpandTemplateBlocksResult> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?
            .expand_template_for_editor(object_id.as_deref(), &template_id, dek.as_ref())
    })
    .await
}

// ---------- Search ----------

#[tauri::command]
pub async fn search_objects(
    state: State<'_, AppState>,
    space_id: String,
    query: String,
    limit: Option<i64>,
) -> AppResult<Vec<SearchHit>> {
    run_read_query(&state, move |db, dek, _, _| {
        db.search_objects(&space_id, &query, limit.unwrap_or(25), dek)
    })
    .await
}

// ---------- Calendar & Daily Notes ----------

#[tauri::command]
pub async fn get_or_create_daily_note(
    state: State<'_, AppState>,
    space_id: String,
    date: String,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?
            .get_or_create_daily_note(&space_id, &date, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn get_calendar_range(
    state: State<'_, AppState>,
    space_id: String,
    start_date: String,
    end_date: String,
) -> AppResult<Vec<CalendarDaySummary>> {
    run_read_query(&state, move |db, dek, _, _| {
        db.get_calendar_range(&space_id, &start_date, &end_date, dek)
    })
    .await
}

#[tauri::command]
pub async fn get_calendar_day(
    state: State<'_, AppState>,
    space_id: String,
    date: String,
) -> AppResult<CalendarDayDetail> {
    run_read_query(&state, move |db, dek, _, _| {
        db.get_calendar_day(&space_id, &date, dek)
    })
    .await
}

// ---------- Tasks ----------

#[tauri::command]
pub async fn list_tasks(
    state: State<'_, AppState>,
    space_id: String,
) -> AppResult<Vec<AggregatedTask>> {
    run_read_query(&state, move |db, dek, _, _| db.list_tasks(&space_id, dek)).await
}

#[tauri::command]
pub async fn toggle_task(
    state: State<'_, AppState>,
    source: String,
    object_id: String,
    block_id: Option<String>,
    completed: bool,
) -> AppResult<()> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.toggle_task(
            &source,
            &object_id,
            block_id.as_deref(),
            completed,
            dek.as_ref(),
        )
    })
    .await
}

// ---------- Tags, Collections, Queries ----------

#[tauri::command]
pub async fn create_tag(state: State<'_, AppState>, input: CreateTagInput) -> AppResult<Tag> {
    run_blocking(&state, move |rt| rt.db_mut()?.create_tag(input)).await
}

#[tauri::command]
pub async fn update_tag(state: State<'_, AppState>, input: UpdateTagInput) -> AppResult<Tag> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.update_tag(input, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn merge_tags(state: State<'_, AppState>, input: MergeTagsInput) -> AppResult<Tag> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.merge_tags(input, dek.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn delete_tag(state: State<'_, AppState>, tag_id: String) -> AppResult<()> {
    run_blocking(&state, move |rt| rt.db_mut()?.delete_tag(&tag_id)).await
}

#[tauri::command]
pub async fn create_collection(
    state: State<'_, AppState>,
    input: CreateCollectionInput,
) -> AppResult<Collection> {
    run_blocking(&state, move |rt| rt.db_mut()?.create_collection(input)).await
}

#[tauri::command]
pub async fn delete_collection(
    state: State<'_, AppState>,
    collection_id: String,
) -> AppResult<()> {
    run_blocking(&state, move |rt| rt.db_mut()?.delete_collection(&collection_id)).await
}

#[tauri::command]
pub async fn upsert_saved_query(
    state: State<'_, AppState>,
    input: UpsertQueryInput,
) -> AppResult<SavedQuery> {
    run_blocking(&state, move |rt| rt.db_mut()?.upsert_saved_query(input)).await
}

#[tauri::command]
pub async fn delete_saved_query(state: State<'_, AppState>, query_id: String) -> AppResult<()> {
    run_blocking(&state, move |rt| rt.db_mut()?.delete_saved_query(&query_id)).await
}

// ---------- Graph ----------

#[tauri::command]
pub async fn get_graph(
    state: State<'_, AppState>,
    space_id: String,
    center_object_id: Option<String>,
    include_tags: bool,
    include_daily: bool,
    include_highlights: Option<bool>,
) -> AppResult<GraphPayload> {
    let inc_hl = include_highlights.unwrap_or(true);
    run_read_query(&state, move |db, dek, _, _| {
        graph::build_graph(
            db,
            &space_id,
            center_object_id.as_deref(),
            include_tags,
            include_daily,
            inc_hl,
            dek,
        )
    })
    .await
}

#[tauri::command]
pub async fn find_weblinks_by_url(
    state: State<'_, AppState>,
    space_id: String,
    url: String,
) -> AppResult<Vec<ObjectSummary>> {
    run_read_query(&state, move |db, dek, _, _| {
        db.find_weblinks_by_url(&space_id, &url, dek)
    })
    .await
}

// ---------- Browser Clipper Native Messaging Registration ----------

#[tauri::command]
pub async fn get_browser_extension_status(
    state: State<'_, AppState>,
) -> AppResult<crate::browser_clipper::BrowserExtensionStatus> {
    let dir = state.app_data_dir.clone();
    spawn_io(move || Ok(crate::browser_clipper::get_extension_status(&dir))).await
}

#[tauri::command]
pub async fn register_browser_extension(
    state: State<'_, AppState>,
    extension_ids: Vec<String>,
    browsers: Vec<String>,
) -> AppResult<crate::browser_clipper::BrowserExtensionStatus> {
    let dir = state.app_data_dir.clone();
    spawn_io(move || {
        crate::browser_clipper::register_extension_host(&dir, extension_ids, browsers)
    })
    .await
}

#[tauri::command]
pub async fn unregister_browser_extension(
    state: State<'_, AppState>,
) -> AppResult<crate::browser_clipper::BrowserExtensionStatus> {
    let dir = state.app_data_dir.clone();
    spawn_io(move || crate::browser_clipper::unregister_extension_host(&dir)).await
}

#[tauri::command]
pub async fn open_browser_extension_folder(state: State<'_, AppState>) -> AppResult<String> {
    let status = crate::browser_clipper::get_extension_status(&state.app_data_dir);
    let folder = status.extension_dir_hint.ok_or_else(|| {
        AppError::NotFound(
            "browser-extension フォルダが見つかりません。プロジェクトの browser-extension/dist を確認してください。".into(),
        )
    })?;
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe")
            .arg(&folder)
            .spawn();
    }
    Ok(folder)
}

// ---------- Storage Engine v2: File Ingestion, CDR Image Preview, Text Preview, & Export ----------

/// Shared outside-mutex streaming ingestion pipeline for `pick_and_ingest_files` and `ingest_dropped_files`.
async fn ingest_verified_paths(
    state: &State<'_, AppState>,
    paths: Vec<PathBuf>,
    space_id: String,
    owner_object_id: Option<String>,
    create_as_file_objects: bool,
) -> AppResult<Vec<IngestedFileResult>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let _ingest_guard = IngestCounterGuard::new(&state.active_ingest_count);

    // 1. Short mutex acquisition: verify unlock, check owner confidentiality, derive domain keys & capture epoch
    let sid_clone = space_id.clone();
    let owner_clone = owner_object_id.clone();
    let (vault_dir, is_confidential, domain, epoch_arc, expected_epoch) =
        run_blocking(state, move |rt| {
            let db = rt.db()?;
            let is_conf = if let Some(ref oid) = owner_clone {
                if let Some((obj_space, conf)) = db
                    .conn
                    .prepare_cached(
                        "SELECT space_id, is_confidential FROM objects WHERE id = ?1 AND deleted_at IS NULL",
                    )?
                    .query_row(params![oid], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                    })
                    .optional()?
                {
                    if obj_space != sid_clone {
                        return Err(AppError::Validation(
                            "指定されたオブジェクトは現在のスペースに属していません。".into(),
                        ));
                    }
                    conf
                } else if let Some(tpl_space) = db
                    .conn
                    .prepare_cached("SELECT space_id FROM object_templates WHERE id = ?1")?
                    .query_row(params![oid], |r| r.get::<_, String>(0))
                    .optional()?
                {
                    if tpl_space != sid_clone {
                        return Err(AppError::Validation(
                            "指定されたテンプレートは現在のスペースに属していません。".into(),
                        ));
                    }
                    false
                } else {
                    return Err(AppError::NotFound("object".into()));
                }
            } else {
                false
            };
            let domain = db.domain_keys(&sid_clone, is_conf);
            Ok((
                rt.vault_dir.clone(),
                is_conf,
                domain,
                Arc::clone(&rt.crypto.session_epoch),
                rt.crypto.current_epoch(),
            ))
        })
        .await?;

    // 2. Heavy handle-consistent streaming encryption + HMAC completely OUTSIDE `AppState.inner`!
    let domain_arc = Arc::new(domain);
    let mut staged_items = Vec::with_capacity(paths.len());
    for p in paths {
        let vdir = vault_dir.clone();
        let dom = Arc::clone(&domain_arc);
        let ep_arc = Arc::clone(&epoch_arc);
        let item = spawn_io(move || {
            let (file, src_meta) = win_fs::open_source_file_verified(&p, &vdir)?;
            let (cls, staged) = sniff_and_stage_reader(
                &vdir,
                &dom,
                &src_meta.original_filename,
                file,
                src_meta.byte_len,
                Some((&ep_arc, expected_epoch)),
            )?;
            Ok((src_meta, cls, staged))
        })
        .await?;
        staged_items.push(item);
    }

    // 3. Short atomic DB commit per staged file (verifies `session_epoch` hasn't locked mid-flight!)
    run_blocking(state, move |rt| {
        if rt.crypto.current_epoch() != expected_epoch || rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        let dek = rt.crypto.dek().copied();
        let db = rt.db_mut()?;
        let mut results = Vec::with_capacity(staged_items.len());
        for (src_meta, cls, staged) in staged_items {
            let asset = db.commit_staged_file_asset(
                &space_id,
                is_confidential,
                &src_meta.original_filename,
                src_meta.origin_zone,
                &cls,
                staged,
            )?;
            let created_object = if create_as_file_objects {
                Some(db.create_standalone_file_object(
                    &space_id,
                    &asset,
                    is_confidential,
                    dek.as_ref(),
                )?)
            } else {
                None
            };
            results.push(IngestedFileResult {
                asset,
                created_object,
            });
        }
        Ok(results)
    })
    .await
}

#[tauri::command]
pub async fn pick_and_ingest_files(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    space_id: String,
    owner_object_id: Option<String>,
    create_as_file_objects: bool,
) -> AppResult<Vec<IngestedFileResult>> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;

    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let mut dlg = rfd::FileDialog::new().set_title("ファイルを選択して暗号化保管（複数選択可）");
        if let Some(ref w) = parent_win {
            dlg = dlg.set_parent(w);
        }
        Ok(dlg.pick_files().unwrap_or_default())
    })
    .await?;

    if picked.is_empty() {
        return Ok(Vec::new());
    }
    if picked.len() > MAX_DROP_FILES_PER_BATCH {
        return Err(AppError::Validation(format!(
            "一度に取り込めるファイル数は最大 {MAX_DROP_FILES_PER_BATCH} 件です。"
        )));
    }

    ingest_verified_paths(
        &state,
        picked,
        space_id,
        owner_object_id,
        create_as_file_objects,
    )
    .await
}

#[tauri::command]
pub async fn ingest_dropped_files(
    state: State<'_, AppState>,
    ticket_id: String,
    space_id: String,
    owner_object_id: Option<String>,
    create_as_file_objects: bool,
) -> AppResult<Vec<IngestedFileResult>> {
    let expected_epoch = run_blocking(&state, |rt| {
        rt.crypto.require_unlocked()?;
        Ok(rt.crypto.current_epoch())
    })
    .await?;
    let paths = state
        .drop_tickets
        .consume_ticket(&ticket_id, expected_epoch)?;
    ingest_verified_paths(
        &state,
        paths,
        space_id,
        owner_object_id,
        create_as_file_objects,
    )
    .await
}

#[tauri::command]
pub async fn store_clipboard_image(
    state: State<'_, AppState>,
    space_id: String,
    owner_object_id: Option<String>,
    bytes_base64: String,
    filename: Option<String>,
) -> AppResult<FileAssetSummary> {
    let max_b64_len = (security::MAX_MEDIA_BYTES / 3 + 2) * 4 + 64;
    if bytes_base64.len() > max_b64_len {
        return Err(AppError::Validation(
            "クリップボード画像サイズが上限（32 MiB）を超えています。".into(),
        ));
    }

    let sid_clone = space_id.clone();
    let owner_clone = owner_object_id.clone();
    let (is_confidential, epoch_arc, expected_epoch) = run_blocking(&state, move |rt| {
        let db = rt.db()?;
        let is_conf = if let Some(ref oid) = owner_clone {
            if let Some((obj_space, conf)) = db
                .conn
                .prepare_cached(
                    "SELECT space_id, is_confidential FROM objects WHERE id = ?1 AND deleted_at IS NULL",
                )?
                .query_row(params![oid], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                })
                .optional()?
            {
                if obj_space != sid_clone {
                    return Err(AppError::Validation("スペースが一致しません。".into()));
                }
                conf
            } else if let Some(tpl_space) = db
                .conn
                .prepare_cached("SELECT space_id FROM object_templates WHERE id = ?1")?
                .query_row(params![oid], |r| r.get::<_, String>(0))
                .optional()?
            {
                if tpl_space != sid_clone {
                    return Err(AppError::Validation("スペースが一致しません。".into()));
                }
                false
            } else {
                return Err(AppError::NotFound("object".into()));
            }
        } else {
            false
        };
        Ok((
            is_conf,
            Arc::clone(&rt.crypto.session_epoch),
            rt.crypto.current_epoch(),
        ))
    })
    .await?;

    // Decode & run CDR sanitization in isolated worker so clipboard screenshots are stored as clean PNG!
    let san = Arc::clone(&state.sanitizer_pool);
    let sid_san = space_id.clone();
    let prot = u8::from(is_confidential);
    let ep_san = Arc::clone(&epoch_arc);
    let clean_png = spawn_io(move || {
        let raw = Zeroizing::new(
            B64.decode(bytes_base64.trim())
                .map_err(|_| AppError::Validation("画像データのデコードに失敗しました。".into()))?,
        );
        let sanitized = san.sanitize_scoped(&ep_san, expected_epoch, &sid_san, prot, &raw, 4096)?;
        Ok(sanitized.bytes)
    })
    .await?;

    let effective_name = filename
        .filter(|s| !s.trim().is_empty())
        .map(|n| {
            let clean = win_fs::normalize_imported_display_name(&n);
            if clean.to_ascii_lowercase().ends_with(".png") {
                clean
            } else {
                format!("{clean}.png")
            }
        })
        .unwrap_or_else(|| {
            format!(
                "clipboard_{}.png",
                chrono::Local::now().format("%Y%m%d_%H%M%S")
            )
        });

    run_blocking(&state, move |rt| {
        if rt.crypto.current_epoch() != expected_epoch || rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        rt.db_mut()?.store_image_asset_with_protection(
            &space_id,
            is_confidential,
            &effective_name,
            &clean_png,
            OriginZone::Internet,
        )
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScopedImagePacketMeta {
    id: String,
    display_name: String,
    mime_type: String,
    size_bytes: i64,
    width: u32,
    height: u32,
    is_animated_source: bool,
}

fn encode_binary_image_packet(
    summary: &FileAssetSummary,
    sanitized: &SanitizedImageOutput,
) -> AppResult<Vec<u8>> {
    let meta = ScopedImagePacketMeta {
        id: summary.id.clone(),
        display_name: summary.display_name.clone(),
        mime_type: sanitized.mime_type.clone(),
        size_bytes: summary.size_bytes,
        width: sanitized.width,
        height: sanitized.height,
        is_animated_source: sanitized.is_animated_source,
    };
    let meta_bytes = serde_json::to_vec(&meta)?;
    let mut packet = Vec::with_capacity(4 + meta_bytes.len() + sanitized.bytes.len());
    packet.extend_from_slice(&(meta_bytes.len() as u32).to_be_bytes());
    packet.extend_from_slice(&meta_bytes);
    packet.extend_from_slice(&sanitized.bytes);
    Ok(packet)
}

fn load_or_sanitize_image(
    vault_dir: &Path,
    san_pool: &ScopedSanitizerPool,
    access: &crate::db::AuthorizedBlobAccess,
    size_class: &str,
    epoch_arc: &Arc<AtomicU64>,
    expected_epoch: u64,
) -> AppResult<SanitizedImageOutput> {
    let (norm_class, max_edge) = match size_class {
        "view2048" => ("view2048", 2048u32),
        _ => ("thumb384", 384u32),
    };
    if access.summary.preview_kind != "image" {
        return Err(AppError::Validation(
            "このファイルは画像プレビューの対象外です。".into(),
        ));
    }
    if access.byte_len == 0 || access.byte_len > security::MAX_MEDIA_BYTES as u64 {
        return Err(AppError::Validation(
            "画像サイズが表示上限（32 MiB）を超えています。".into(),
        ));
    }

    // 1. Check encrypted `.gthumb` cache first (`O(1)` fast path)
    if let Some(cached_payload) = blob_store::read_encrypted_thumb_cache(
        vault_dir,
        &access.dek,
        &access.blob_id_hex,
        norm_class,
        CDR_POLICY_VERSION,
    ) && let Some(hit) = SanitizedImageOutput::from_cache_payload(&cached_payload)
    {
        return Ok(hit);
    }

    // 2. Cache miss -> full-stream authenticate & decrypt bounded image bytes
    let raw_plain = blob_store::read_verified_blob_bounded(
        vault_dir,
        &access.domain,
        &access.blob_id_hex,
        &access.dek,
        access.byte_len,
        &access.content_hmac,
        security::MAX_MEDIA_BYTES,
        Some((epoch_arc, expected_epoch)),
    )?;

    // 3. Run isolated CDR worker subprocess (strips all metadata, normalizes EXIF, static frame 0)
    let sanitized = san_pool.sanitize_scoped(
        epoch_arc,
        expected_epoch,
        &access.summary.space_id,
        access.summary.protection,
        &raw_plain,
        max_edge,
    )?;

    // 4. Persist encrypted `.gthumb` cache only if session epoch did not lock
    if epoch_arc.load(Ordering::SeqCst) == expected_epoch {
        let packed = sanitized.to_cache_payload();
        let _ = blob_store::write_encrypted_thumb_cache(
            vault_dir,
            &access.dek,
            &access.blob_id_hex,
            norm_class,
            CDR_POLICY_VERSION,
            &packed,
        );
    }

    Ok(sanitized)
}

#[tauri::command]
pub async fn get_scoped_image_binary(
    state: State<'_, AppState>,
    scope: AssetOwnerScope,
    size_class: Option<String>,
) -> AppResult<tauri::ipc::Response> {
    let san = Arc::clone(&state.sanitizer_pool);
    let leases = Arc::clone(&state.blob_leases);
    let sclass = size_class.unwrap_or_else(|| "thumb384".into());

    let (vault_dir, access, _lease, epoch_arc, expected_epoch) =
        run_read_query(&state, move |db, dek, ep_arc, ep_val| {
            let access = db.authorize_asset_access(&scope, dek.is_some())?;
            let lease = leases.acquire(&access.blob_id_hex);
            Ok((db.vault_dir.clone(), access, lease, ep_arc, ep_val))
        })
        .await?;

    let packet = spawn_io(move || {
        let sanitized = load_or_sanitize_image(
            &vault_dir,
            &san,
            &access,
            &sclass,
            &epoch_arc,
            expected_epoch,
        )?;
        encode_binary_image_packet(&access.summary, &sanitized)
    })
    .await?;

    Ok(tauri::ipc::Response::new(packet))
}

#[tauri::command]
pub async fn get_text_file_preview(
    state: State<'_, AppState>,
    scope: AssetOwnerScope,
) -> AppResult<TextPreviewPayload> {
    let leases = Arc::clone(&state.blob_leases);
    let (vault_dir, access, _lease, epoch_arc, expected_epoch) =
        run_read_query(&state, move |db, dek, ep_arc, ep_val| {
            let access = db.authorize_asset_access(&scope, dek.is_some())?;
            let lease = leases.acquire(&access.blob_id_hex);
            Ok((db.vault_dir.clone(), access, lease, ep_arc, ep_val))
        })
        .await?;

    spawn_io(move || {
        if access.summary.preview_kind != "text" {
            return Ok(TextPreviewPayload {
                asset_id: access.summary.id,
                display_name: access.summary.display_name,
                original_ext: access.summary.original_ext,
                size_bytes: access.summary.size_bytes,
                total_lines: 0,
                text: String::new(),
                previewable: false,
                fallback_reason: access.summary.preview_reason,
            });
        }
        let raw_bytes = match blob_store::read_verified_blob_bounded(
            &vault_dir,
            &access.domain,
            &access.blob_id_hex,
            &access.dek,
            access.byte_len,
            &access.content_hmac,
            security::MAX_TEXT_PREVIEW_BYTES,
            Some((&epoch_arc, expected_epoch)),
        ) {
            Ok(b) => b,
            Err(e) => {
                return Ok(TextPreviewPayload {
                    asset_id: access.summary.id,
                    display_name: access.summary.display_name,
                    original_ext: access.summary.original_ext,
                    size_bytes: access.summary.size_bytes,
                    total_lines: 0,
                    text: String::new(),
                    previewable: false,
                    fallback_reason: Some(e.to_string()),
                });
            }
        };
        Ok(decode_strict_utf8_text_preview(&access.summary, &raw_bytes))
    })
    .await
}

#[tauri::command]
pub async fn export_file_asset_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    scope: AssetOwnerScope,
    allow_warned: Option<bool>,
    confirm_token: Option<String>,
) -> AppResult<ExportFileOutcome> {
    let leases = Arc::clone(&state.blob_leases);
    let (vault_dir, access, _lease, epoch_arc, expected_epoch) =
        run_read_query(&state, move |db, dek, ep_arc, ep_val| {
            let access = db.authorize_asset_access(&scope, dek.is_some())?;
            let lease = leases.acquire(&access.blob_id_hex);
            Ok((db.vault_dir.clone(), access, lease, ep_arc, ep_val))
        })
        .await?;

    let allow = allow_warned.unwrap_or(false);
    let dest_path = if let Some(ref tok) = confirm_token {
        state
            .pending_exports
            .consume(tok, expected_epoch, &access.summary.id)?
    } else {
        let default_name = win_fs::sanitize_and_validate_export_filename(&access.summary.display_name)
            .unwrap_or_else(|_| "exported_file.bin".into());
        let parent_win = app.get_webview_window("main");
        let picked = spawn_io(move || {
            let mut dlg = rfd::FileDialog::new()
                .set_title("ファイルを名前を付けて保存（原本書き出し）")
                .set_file_name(&default_name);
            if let Some(ref w) = parent_win {
                dlg = dlg.set_parent(w);
            }
            Ok(dlg.save_file())
        })
        .await?;
        let Some(p) = picked else {
            return Ok(ExportFileOutcome {
                status: "cancelled".into(),
                saved_path: None,
                confirm_reason: None,
                suggested_path: None,
            });
        };
        p
    };

    vault_crypto::validate_local_disk_path(&dest_path)?;
    vault_crypto::reject_path_inside_vault(&dest_path, &vault_dir)?;

    let dest_name = dest_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| AppError::Validation("保存先ファイル名が不正です。".into()))?;
    let _ = win_fs::sanitize_and_validate_export_filename(dest_name)?;
    let dest_parent = dest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| AppError::Validation("保存先フォルダが不正です。".into()))?
        .to_path_buf();

    let origin_zone = OriginZone::from_i64(access.summary.origin_zone);
    let is_exec =
        access.summary.is_executable || win_fs::is_dangerous_executable_ext(dest_name);
    let supports_ads = win_fs::volume_supports_named_streams(&dest_parent).unwrap_or(false);

    // Require explicit user confirmation for executable exports or non-NTFS MotW loss!
    if !allow {
        let mut warnings = Vec::new();
        if is_exec {
            warnings.push(
                "このファイルは実行可能形式またはスクリプトです。信頼できるファイルである場合のみ保存してください。"
                    .to_string(),
            );
        }
        if origin_zone.requires_motw() && !supports_ads {
            warnings.push(
                "保存先ドライブ（exFAT / FAT32 等）は Windows 保護マーク（Zone.Identifier / SmartScreen 保護）に非対応です。"
                    .to_string(),
            );
        }
        if !warnings.is_empty() {
            let tok = state.pending_exports.insert(
                expected_epoch,
                &access.summary.id,
                dest_path,
            )?;
            return Ok(ExportFileOutcome {
                status: "needs_confirm".into(),
                saved_path: None,
                confirm_reason: Some(warnings.join("\n")),
                suggested_path: Some(tok),
            });
        }
    }

    let saved_str = spawn_io(move || {
        win_fs::check_volume_free_space(&dest_parent, access.byte_len, 64 * 1024 * 1024)?;
        let (mut stg_file, stg_path) =
            win_fs::create_exclusive_staging_file(&dest_parent, ".gcap_part")?;

        let dec_res = blob_store::stream_decrypt_verified_blob(
            &vault_dir,
            &access.domain,
            &access.blob_id_hex,
            &access.dek,
            access.byte_len,
            &access.content_hmac,
            Some((&epoch_arc, expected_epoch)),
            &mut stg_file,
        );
        if let Err(e) = dec_res {
            drop(stg_file);
            let _ = fs::remove_file(&stg_path);
            return Err(e);
        }
        if let Err(e) = stg_file.sync_all() {
            drop(stg_file);
            let _ = fs::remove_file(&stg_path);
            return Err(e.into());
        }

        if origin_zone.requires_motw() && supports_ads {
            if let Err(e) = win_fs::write_and_verify_motw(&stg_path, origin_zone) {
                drop(stg_file);
                let _ = fs::remove_file(&stg_path);
                return Err(e);
            }
        }

        // Publish atomically (allowing replacement ONLY because the path came directly from OS Save-As dialog)
        match win_fs::atomic_publish_export_handle(&stg_file, &dest_path, true) {
            Ok(true) => {
                drop(stg_file);
                #[cfg(not(target_os = "windows"))]
                {
                    fs::rename(&stg_path, &dest_path)?;
                }
                Ok(dest_path.to_string_lossy().to_string())
            }
            Ok(false) => {
                drop(stg_file);
                let _ = fs::remove_file(&stg_path);
                Err(AppError::Conflict("保存先ファイルが既に使用中です。".into()))
            }
            Err(e) => {
                drop(stg_file);
                let _ = fs::remove_file(&stg_path);
                Err(e)
            }
        }
    })
    .await?;

    Ok(ExportFileOutcome {
        status: "saved".into(),
        saved_path: Some(saved_str),
        confirm_reason: None,
        suggested_path: None,
    })
}

#[tauri::command]
pub async fn rename_file_asset(
    state: State<'_, AppState>,
    space_id: String,
    asset_id: String,
    new_name: String,
) -> AppResult<FileAssetSummary> {
    run_blocking(&state, move |rt| {
        let dek_unlocked = rt.crypto.dek().is_some();
        rt.db_mut()?
            .rename_file_asset(&space_id, &asset_id, &new_name, dek_unlocked)
    })
    .await
}

#[tauri::command]
pub async fn search_reusable_file_assets(
    state: State<'_, AppState>,
    space_id: String,
    query: String,
    limit: Option<usize>,
) -> AppResult<Vec<FileAssetSummary>> {
    run_read_query(&state, move |db, _, _, _| {
        db.search_reusable_file_assets(&space_id, &query, limit.unwrap_or(50), None)
    })
    .await
}

#[tauri::command]
pub async fn promote_asset_to_file_object(
    state: State<'_, AppState>,
    scope: AssetOwnerScope,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        let db = rt.db_mut()?;
        let access = db.authorize_asset_access(&scope, dek.is_some())?;
        let is_conf = access.summary.protection == 1;
        db.create_standalone_file_object(
            &scope.space_id,
            &access.summary,
            is_conf,
            dek.as_ref(),
        )
    })
    .await
}

// ---------- Legacy Image Command Compatibility Wrappers (All Hardened via CDR!) ----------

#[tauri::command]
pub async fn pick_and_store_image(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    space_id: String,
) -> AppResult<Option<MediaAssetPayload>> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;

    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let mut dlg = rfd::FileDialog::new()
            .set_title("画像を選択 (PNG / JPEG / GIF / WEBP)")
            .add_filter("Images", &["png", "jpg", "jpeg", "gif", "webp"]);
        if let Some(ref w) = parent_win {
            dlg = dlg.set_parent(w);
        }
        Ok(dlg.pick_file())
    })
    .await?;

    let Some(path) = picked else {
        return Ok(None);
    };
    let ingested =
        ingest_verified_paths(&state, vec![path], space_id, None, false).await?;
    let Some(first) = ingested.into_iter().next() else {
        return Ok(None);
    };
    if first.asset.preview_kind != "image" {
        return Err(AppError::Validation(
            first
                .asset
                .preview_reason
                .unwrap_or_else(|| "有効な画像ファイル（PNG / JPEG / GIF / WebP）ではありません。".into()),
        ));
    }
    Ok(Some(MediaAssetPayload {
        id: first.asset.id.clone(),
        filename: first.asset.display_name,
        mime_type: first.asset.mime_hint,
        size_bytes: first.asset.size_bytes,
        sha256: first.asset.id,
    }))
}

#[tauri::command]
pub async fn get_image_asset(
    state: State<'_, AppState>,
    media_id: String,
) -> AppResult<MediaAssetPayload> {
    run_read_query(&state, move |db, _, _, _| db.load_image_asset(&media_id)).await
}

#[tauri::command]
pub async fn get_image_binary(
    state: State<'_, AppState>,
    media_id: String,
) -> AppResult<tauri::ipc::Response> {
    let san = Arc::clone(&state.sanitizer_pool);
    let leases = Arc::clone(&state.blob_leases);
    let (vault_dir, access, _lease, epoch_arc, expected_epoch) =
        run_read_query(&state, move |db, dek, ep_arc, ep_val| {
            let space_id: String = db
                .conn
                .prepare_cached("SELECT space_id FROM file_assets WHERE id = ?1")?
                .query_row(params![&media_id], |r| r.get(0))?;
            let access =
                db.load_authorized_blob_by_asset_id(&media_id, &space_id, dek.is_some(), true)?;
            let lease = leases.acquire(&access.blob_id_hex);
            Ok((db.vault_dir.clone(), access, lease, ep_arc, ep_val))
        })
        .await?;

    let packet = spawn_io(move || {
        let sanitized = load_or_sanitize_image(
            &vault_dir,
            &san,
            &access,
            "view2048",
            &epoch_arc,
            expected_epoch,
        )?;
        encode_binary_image_packet(&access.summary, &sanitized)
    })
    .await?;
    Ok(tauri::ipc::Response::new(packet))
}

#[tauri::command]
pub async fn store_image_bytes(
    state: State<'_, AppState>,
    space_id: String,
    filename: String,
    bytes_base64: String,
) -> AppResult<MediaAssetPayload> {
    let summary =
        store_clipboard_image(state, space_id, None, bytes_base64, Some(filename)).await?;
    Ok(MediaAssetPayload {
        id: summary.id.clone(),
        filename: summary.display_name,
        mime_type: summary.mime_hint,
        size_bytes: summary.size_bytes,
        sha256: summary.id,
    })
}

// ---------- Weblink Metadata & Safe External URL ----------

const WEBLINK_ENRICH_CONCURRENCY: usize = 6;

async fn wait_for_cancel_or_lock(
    cancel_flag: &AtomicBool,
    epoch_arc: &AtomicU64,
    expected_epoch: u64,
) {
    loop {
        if cancel_flag.load(Ordering::SeqCst)
            || epoch_arc.load(Ordering::SeqCst) != expected_epoch
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

fn launch_weblink_enrichment_job(
    app: tauri::AppHandle,
    state: &State<'_, AppState>,
    space_id: String,
    targets: Vec<weblink::WeblinkEnrichTarget>,
    epoch_arc: Arc<AtomicU64>,
    expected_epoch: u64,
) -> WeblinkEnrichStartResult {
    if targets.is_empty() {
        return WeblinkEnrichStartResult {
            job_id: None,
            queued: 0,
        };
    }

    let total = targets.len();
    let job_id = crate::db::new_id();
    let cancel_flag = state.weblink_enrich_jobs.register(&job_id, &space_id);
    let inner = Arc::clone(&state.inner);
    let sanitizer_pool = Arc::clone(&state.sanitizer_pool);
    let jobs_registry = Arc::clone(&state.weblink_enrich_jobs);
    let active_ingest = Arc::clone(&state.active_ingest_count);

    let _ = app.emit(
        "weblink:enrich-progress",
        WeblinkEnrichProgressEvent {
            job_id: job_id.clone(),
            space_id: space_id.clone(),
            total,
            completed: 0,
            enriched: 0,
            failed: 0,
            done: false,
            cancelled: false,
            updated_object: None,
        },
    );

    let bg_job_id = job_id.clone();
    let bg_space_id = space_id.clone();
    tauri::async_runtime::spawn(async move {
        let _ingest_guard = IngestCounterGuard::new(&active_ingest);
        let queue = Arc::new(Mutex::new(VecDeque::from(targets)));
        let completed_cnt = Arc::new(AtomicUsize::new(0));
        let enriched_cnt = Arc::new(AtomicUsize::new(0));
        let failed_cnt = Arc::new(AtomicUsize::new(0));

        let worker_count = total.min(WEBLINK_ENRICH_CONCURRENCY);
        let mut handles = Vec::with_capacity(worker_count);

        for _ in 0..worker_count {
            let app_w = app.clone();
            let job_id_w = bg_job_id.clone();
            let space_id_w = bg_space_id.clone();
            let queue_w = Arc::clone(&queue);
            let cancel_w = Arc::clone(&cancel_flag);
            let epoch_w = Arc::clone(&epoch_arc);
            let inner_w = Arc::clone(&inner);
            let san_w = Arc::clone(&sanitizer_pool);
            let completed_w = Arc::clone(&completed_cnt);
            let enriched_w = Arc::clone(&enriched_cnt);
            let failed_w = Arc::clone(&failed_cnt);

            handles.push(tauri::async_runtime::spawn(async move {
                loop {
                    if cancel_w.load(Ordering::SeqCst)
                        || epoch_w.load(Ordering::SeqCst) != expected_epoch
                    {
                        break;
                    }
                    let next_target = queue_w.lock().ok().and_then(|mut q| q.pop_front());
                    let Some(target) = next_target else {
                        break;
                    };

                    let fetch_opts = weblink::FetchMetadataOptions {
                        fetch_thumbnail: target.needs.needs_cover,
                        fetch_favicon: target.needs.needs_favicon,
                    };

                    let meta_res = tokio::select! {
                        biased;
                        _ = wait_for_cancel_or_lock(&cancel_w, &epoch_w, expected_epoch) => {
                            break;
                        }
                        res = weblink::fetch_url_metadata_with_options(&target.url, fetch_opts) => res,
                    };

                    if cancel_w.load(Ordering::SeqCst)
                        || epoch_w.load(Ordering::SeqCst) != expected_epoch
                    {
                        break;
                    }

                    let meta = match meta_res {
                        Ok(m) => m,
                        Err(_) => {
                            let done_n = completed_w.fetch_add(1, Ordering::SeqCst) + 1;
                            let fail_n = failed_w.fetch_add(1, Ordering::SeqCst) + 1;
                            let enr_n = enriched_w.load(Ordering::SeqCst);
                            let _ = app_w.emit(
                                "weblink:enrich-progress",
                                WeblinkEnrichProgressEvent {
                                    job_id: job_id_w.clone(),
                                    space_id: space_id_w.clone(),
                                    total,
                                    completed: done_n,
                                    enriched: enr_n,
                                    failed: fail_n,
                                    done: false,
                                    cancelled: false,
                                    updated_object: None,
                                },
                            );
                            continue;
                        }
                    };

                    // Run downloaded thumbnail through isolated CDR sanitizer OUTSIDE vault mutex
                    let clean_cover_png: Option<Vec<u8>> = if meta.fetched
                        && target.needs.needs_cover
                        && let Some(ref b64) = meta.thumbnail_base64
                    {
                        let b64_owned = b64.clone();
                        let san_clone = Arc::clone(&san_w);
                        let ep_clone = Arc::clone(&epoch_w);
                        let sid_clone = target.space_id.clone();
                        let prot = u8::from(target.is_confidential);
                        tauri::async_runtime::spawn_blocking(move || {
                            let raw = Zeroizing::new(B64.decode(b64_owned.trim()).ok()?);
                            let sanitized = san_clone
                                .sanitize_scoped(
                                    &ep_clone,
                                    expected_epoch,
                                    &sid_clone,
                                    prot,
                                    &raw,
                                    4096,
                                )
                                .ok()?;
                            Some(sanitized.bytes)
                        })
                        .await
                        .ok()
                        .flatten()
                    } else {
                        None
                    };

                    if cancel_w.load(Ordering::SeqCst)
                        || epoch_w.load(Ordering::SeqCst) != expected_epoch
                    {
                        break;
                    }

                    // Short atomic commit inside SQLite (never extends idle auto-lock timer!)
                    let inner_commit = Arc::clone(&inner_w);
                    let oid_commit = target.object_id.clone();
                    let meta_fetched = meta.fetched;
                    let meta_has_favicon = meta
                        .favicon_data_url
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty());
                    let commit_res = tauri::async_runtime::spawn_blocking(move || {
                        let mut guard = inner_commit
                            .lock()
                            .map_err(|_| AppError::Database("State lock poisoned".into()))?;
                        let rt = guard
                            .as_mut()
                            .ok_or_else(|| AppError::Database("Vault runtime unavailable".into()))?;
                        if rt.crypto.current_epoch() != expected_epoch || rt.crypto.is_locked() {
                            return Err(AppError::VaultLocked);
                        }
                        let dek = rt.crypto.dek().copied();
                        let db = rt.db_mut_untouched()?;
                        db.apply_weblink_enrichment(
                            &oid_commit,
                            &meta,
                            clean_cover_png.as_deref(),
                            dek.as_ref(),
                        )
                    })
                    .await
                    .map_err(|e| AppError::Io(e.to_string()))
                    .and_then(|r| r);

                    match commit_res {
                        Ok(Some(detail)) => {
                            let done_n = completed_w.fetch_add(1, Ordering::SeqCst) + 1;
                            let enr_n = enriched_w.fetch_add(1, Ordering::SeqCst) + 1;
                            let fail_n = failed_w.load(Ordering::SeqCst);
                            let _ = app_w.emit(
                                "weblink:enrich-progress",
                                WeblinkEnrichProgressEvent {
                                    job_id: job_id_w.clone(),
                                    space_id: space_id_w.clone(),
                                    total,
                                    completed: done_n,
                                    enriched: enr_n,
                                    failed: fail_n,
                                    done: false,
                                    cancelled: false,
                                    updated_object: Some(detail),
                                },
                            );
                        }
                        Ok(None) => {
                            let done_n = completed_w.fetch_add(1, Ordering::SeqCst) + 1;
                            let fail_n = if !meta_fetched && !meta_has_favicon {
                                failed_w.fetch_add(1, Ordering::SeqCst) + 1
                            } else {
                                failed_w.load(Ordering::SeqCst)
                            };
                            let enr_n = enriched_w.load(Ordering::SeqCst);
                            let _ = app_w.emit(
                                "weblink:enrich-progress",
                                WeblinkEnrichProgressEvent {
                                    job_id: job_id_w.clone(),
                                    space_id: space_id_w.clone(),
                                    total,
                                    completed: done_n,
                                    enriched: enr_n,
                                    failed: fail_n,
                                    done: false,
                                    cancelled: false,
                                    updated_object: None,
                                },
                            );
                        }
                        Err(AppError::VaultLocked) => {
                            break;
                        }
                        Err(_) => {
                            let done_n = completed_w.fetch_add(1, Ordering::SeqCst) + 1;
                            let fail_n = failed_w.fetch_add(1, Ordering::SeqCst) + 1;
                            let enr_n = enriched_w.load(Ordering::SeqCst);
                            let _ = app_w.emit(
                                "weblink:enrich-progress",
                                WeblinkEnrichProgressEvent {
                                    job_id: job_id_w.clone(),
                                    space_id: space_id_w.clone(),
                                    total,
                                    completed: done_n,
                                    enriched: enr_n,
                                    failed: fail_n,
                                    done: false,
                                    cancelled: false,
                                    updated_object: None,
                                },
                            );
                        }
                    }
                }
            }));
        }

        for h in handles {
            let _ = h.await;
        }

        jobs_registry.remove(&bg_job_id);
        if epoch_arc.load(Ordering::SeqCst) == expected_epoch {
            let _ = app.emit(
                "weblink:enrich-progress",
                WeblinkEnrichProgressEvent {
                    job_id: bg_job_id,
                    space_id: bg_space_id,
                    total,
                    completed: completed_cnt.load(Ordering::SeqCst),
                    enriched: enriched_cnt.load(Ordering::SeqCst),
                    failed: failed_cnt.load(Ordering::SeqCst),
                    done: true,
                    cancelled: cancel_flag.load(Ordering::SeqCst),
                    updated_object: None,
                },
            );
        }
    });

    WeblinkEnrichStartResult {
        job_id: Some(job_id),
        queued: total,
    }
}

#[tauri::command]
pub async fn fetch_url_metadata(
    state: State<'_, AppState>,
    url: String,
) -> AppResult<WeblinkMetadata> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;
    weblink::fetch_url_metadata(&url).await
}

#[tauri::command]
pub async fn enrich_space_weblinks(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    space_id: String,
    object_ids: Option<Vec<String>>,
) -> AppResult<WeblinkEnrichStartResult> {
    let sid_clone = space_id.clone();
    let (targets, epoch_arc, expected_epoch) = run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        let ep_arc = Arc::clone(&rt.crypto.session_epoch);
        let ep_val = rt.crypto.current_epoch();
        let db = rt.db()?;
        let targets =
            db.collect_weblink_enrichment_targets(&sid_clone, object_ids.as_deref(), dek.as_ref())?;
        Ok((targets, ep_arc, ep_val))
    })
    .await?;

    Ok(launch_weblink_enrichment_job(
        app,
        &state,
        space_id,
        targets,
        epoch_arc,
        expected_epoch,
    ))
}

#[tauri::command]
pub fn cancel_weblink_enrichment(
    state: State<'_, AppState>,
    job_id: String,
) -> AppResult<bool> {
    Ok(state.weblink_enrich_jobs.cancel(&job_id))
}

#[tauri::command]
pub async fn open_external_url(state: State<'_, AppState>, url: String) -> AppResult<()> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;
    spawn_io(move || weblink::open_external_url(&url)).await
}

// ---------- Data Safety, Backups, Recovery, GC, Export & Import ----------

#[tauri::command]
pub async fn get_vault_health(state: State<'_, AppState>) -> AppResult<VaultHealthReport> {
    let (vault_dir, gen_name, db_path, gen_key, vmk) = run_blocking(&state, |rt| {
        let vmk = rt.crypto.vmk().cloned();
        let db = rt.db()?;
        Ok((
            db.vault_dir.clone(),
            db.gen_name.clone(),
            db.db_path.clone(),
            db.gen_key.clone(),
            vmk,
        ))
    })
    .await?;
    spawn_io(move || {
        backup::verify_vault_health_detached(&vault_dir, &gen_name, &db_path, &gen_key, vmk.as_ref())
    })
    .await
}

#[tauri::command]
pub async fn create_snapshot(
    state: State<'_, AppState>,
    tag: Option<String>,
) -> AppResult<BackupSnapshotInfo> {
    let (vault_dir, gen_name, db_path, gen_key, vmk, subkeys) = run_blocking(&state, |rt| {
        rt.crypto.require_unlocked()?;
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let subkeys = rt.current_subkeys()?;
        let db = rt.db()?;
        Ok((
            db.vault_dir.clone(),
            db.gen_name.clone(),
            db.db_path.clone(),
            db.gen_key.clone(),
            vmk,
            subkeys,
        ))
    })
    .await?;
    let tag_str = tag.unwrap_or_else(|| "manual".to_string());
    spawn_io(move || {
        backup::create_atomic_snapshot_detached(
            &vault_dir,
            &gen_name,
            &db_path,
            &gen_key,
            &vmk,
            Some(&subkeys),
            &tag_str,
        )
    })
    .await
}

#[tauri::command]
pub async fn list_snapshots(
    state: State<'_, AppState>,
    verify_hashes: Option<bool>,
) -> AppResult<Vec<BackupSnapshotInfo>> {
    let (vault_dir, active_gen) = run_blocking(&state, |rt| {
        if rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        Ok((rt.vault_dir.clone(), rt.active_gen.clone()))
    })
    .await?;
    let verify = verify_hashes.unwrap_or(false);
    spawn_io(move || backup::list_snapshots_ex(&vault_dir, active_gen.as_deref(), verify)).await
}

#[tauri::command]
pub async fn restore_snapshot(state: State<'_, AppState>, filename: String) -> AppResult<()> {
    let pool = Arc::clone(&state.read_pool);
    let san = Arc::clone(&state.sanitizer_pool);
    let enrich_jobs = Arc::clone(&state.weblink_enrich_jobs);
    run_blocking(&state, move |rt| {
        if let Ok(mut rp) = pool.lock() {
            rp.clear();
        }
        san.kill_all();
        enrich_jobs.cancel_all();
        rt.restore_snapshot(&filename)
    })
    .await
}

/// Purge all non-active local snapshots and immediately run GC to reclaim snapshot-pinned `.gblob` disk space.
#[tauri::command]
pub async fn purge_old_snapshots_and_gc(
    state: State<'_, AppState>,
) -> AppResult<VaultHealthReport> {
    let leases = Arc::clone(&state.blob_leases);
    run_blocking(&state, move |rt| {
        rt.crypto.require_unlocked()?;
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let active_gen = rt.active_gen.clone();
        backup::purge_all_inactive_snapshots(&rt.vault_dir, active_gen.as_deref())?;
        let retained =
            backup::collect_snapshot_retained_blobs(&rt.vault_dir, active_gen.as_deref(), &vmk)?;
        let active_leased = leases.active_set();
        // Queue any unreferenced file_assets just in case, then sweep
        rt.db_mut()?.conn.execute_batch(
            "INSERT OR IGNORE INTO gc_candidates (asset_id, queued_at)
             SELECT a.id, datetime('now') FROM file_assets a
             WHERE NOT EXISTS (SELECT 1 FROM object_asset_refs r WHERE r.asset_id = a.id)
               AND NOT EXISTS (SELECT 1 FROM revision_asset_refs rr WHERE rr.asset_id = a.id)
               AND NOT EXISTS (SELECT 1 FROM template_asset_refs tr WHERE tr.asset_id = a.id);",
        )?;
        let _ = rt.db_mut()?.run_gc_sweep(&retained, &active_leased)?;
        let _ = rt
            .db()?
            .reclaim_orphaned_gblob_files(&retained, &active_leased)?;
        let db = rt.db()?;
        backup::verify_vault_health(db, Some(&vmk))
    })
    .await
}

#[tauri::command]
pub async fn export_encrypted_backup_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    passphrase: String,
) -> AppResult<Option<String>> {
    let passphrase = Zeroizing::new(passphrase);
    security::validate_backup_passphrase_strength(&passphrase)?;
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;

    let default_name = format!(
        "gapacities_backup_{}.gcap",
        chrono::Local::now().format("%Y%m%d_%H%M")
    );
    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let mut dlg = rfd::FileDialog::new()
            .set_title("暗号化バックアップを保存 (.gcap v6 — 全DB＋全添付ファイル＋機密鍵暗号化)")
            .set_file_name(&default_name)
            .add_filter("Gapacities Encrypted Vault", &["gcap"]);
        if let Some(ref w) = parent_win {
            dlg = dlg.set_parent(w);
        }
        Ok(dlg.save_file())
    })
    .await?;

    let Some(dest) = picked else {
        return Ok(None);
    };

    let (vault_dir, db_path, gen_key, subkeys) = run_blocking(&state, |rt| {
        rt.crypto.require_unlocked()?;
        let subkeys = rt.current_subkeys()?;
        let db = rt.db()?;
        Ok((
            db.vault_dir.clone(),
            db.db_path.clone(),
            db.gen_key.clone(),
            subkeys,
        ))
    })
    .await?;

    spawn_io(move || {
        backup::export_encrypted_vault_detached(
            &vault_dir,
            &db_path,
            &gen_key,
            &subkeys,
            &dest,
            &passphrase,
        )?;
        Ok(Some(dest.to_string_lossy().to_string()))
    })
    .await
}

#[tauri::command]
pub async fn import_encrypted_backup_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    passphrase: String,
) -> AppResult<bool> {
    let passphrase = Zeroizing::new(passphrase);
    let vault_dir = run_blocking(&state, |rt| {
        if rt.crypto.is_locked() && rt.recovery_error.is_none() {
            return Err(AppError::VaultLocked);
        }
        Ok(rt.vault_dir.clone())
    })
    .await?;

    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let mut dlg = rfd::FileDialog::new()
            .set_title("暗号化バックアップを復元 (.gcap v6)")
            .add_filter("Gapacities Encrypted Vault", &["gcap"]);
        if let Some(ref w) = parent_win {
            dlg = dlg.set_parent(w);
        }
        Ok(dlg.pick_file())
    })
    .await?;

    let Some(src) = picked else {
        return Ok(false);
    };

    let staged = spawn_io(move || backup::stage_decrypted_gcap(&vault_dir, &src, &passphrase)).await?;

    let pool = Arc::clone(&state.read_pool);
    let san = Arc::clone(&state.sanitizer_pool);
    let enrich_jobs = Arc::clone(&state.weblink_enrich_jobs);
    run_blocking(&state, move |rt| {
        if let Ok(mut rp) = pool.lock() {
            rp.clear();
        }
        san.kill_all();
        enrich_jobs.cancel_all();
        rt.activate_staged_gcap_import(staged)?;
        Ok(true)
    })
    .await
}

#[tauri::command]
pub async fn export_markdown_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    space_id: String,
    include_attachments: Option<bool>,
) -> AppResult<Option<usize>> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;

    let with_files = include_attachments.unwrap_or(false);
    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let title = if with_files {
            "Markdown + JSON + 添付ファイル エクスポート先フォルダを選択"
        } else {
            "Markdown + JSON（添付は参照リンクのみ）エクスポート先フォルダを選択"
        };
        let mut dlg = rfd::FileDialog::new().set_title(title);
        if let Some(ref w) = parent_win {
            dlg = dlg.set_parent(w);
        }
        Ok(dlg.pick_folder())
    })
    .await?;

    let Some(dir) = picked else {
        return Ok(None);
    };

    let (vault_dir, gen_name, db_path, gen_key, subkeys, hlc, dek) = run_blocking(&state, |rt| {
        let dek = rt.crypto.dek().copied();
        let subkeys = rt.current_subkeys()?;
        let db = rt.db()?;
        Ok((
            db.vault_dir.clone(),
            db.gen_name.clone(),
            db.db_path.clone(),
            db.gen_key.clone(),
            subkeys,
            Arc::clone(&db.hlc),
            dek,
        ))
    })
    .await?;

    spawn_io(move || {
        let count = backup::export_markdown_bundle_detached(
            &vault_dir,
            &gen_name,
            &db_path,
            &gen_key,
            &subkeys,
            hlc,
            &space_id,
            &dir,
            dek.as_ref(),
            with_files,
        )?;
        Ok(Some(count))
    })
    .await
}

#[tauri::command]
pub async fn import_markdown_or_json_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    space_id: String,
    mode: Option<String>,
) -> AppResult<Option<ImportBundleReport>> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;

    let pick_folder = mode.as_deref() == Some("folder");
    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let mut dlg = rfd::FileDialog::new();
        if let Some(ref w) = parent_win {
            dlg = dlg.set_parent(w);
        }
        if pick_folder {
            Ok(dlg
                .set_title("Markdown / space_export.json を含むフォルダを選択")
                .pick_folder())
        } else {
            Ok(dlg
                .set_title("インポートする Markdown (.md) または JSON (space_export.json) を選択")
                .add_filter("Markdown & JSON", &["md", "markdown", "json"])
                .pick_file())
        }
    })
    .await?;

    let Some(src) = picked else {
        return Ok(None);
    };

    let snap_params = run_blocking(&state, |rt| {
        let vmk = rt.crypto.vmk().cloned();
        let subkeys = rt.current_subkeys().ok();
        let db = rt.db()?;
        Ok(vmk.zip(subkeys).map(|(v, sub)| {
            (
                db.vault_dir.clone(),
                db.gen_name.clone(),
                db.db_path.clone(),
                db.gen_key.clone(),
                v,
                sub,
            )
        }))
    })
    .await?;
    if let Some((vdir, gen_name, db_path, gen_key, vmk, subkeys)) = snap_params {
        let _ = spawn_io(move || {
            backup::create_atomic_snapshot_detached(
                &vdir,
                &gen_name,
                &db_path,
                &gen_key,
                &vmk,
                Some(&subkeys),
                "pre_import",
            )
        })
        .await;
    }

    let (mut report, enrich_pack) = run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        let ep_arc = Arc::clone(&rt.crypto.session_epoch);
        let ep_val = rt.crypto.current_epoch();
        let db = rt.db_mut()?;
        let report = backup::import_markdown_or_json(db, &space_id, &src, dek.as_ref())?;
        let auto_fetch_enabled = db
            .get_all_app_settings()
            .ok()
            .and_then(|s| s.get("weblinkAutoFetch").and_then(|v| v.as_bool()))
            .unwrap_or(false);
        let enrich_pack = if auto_fetch_enabled && !report.imported_weblink_ids.is_empty() {
            let target_sid = report
                .target_space_id
                .clone()
                .unwrap_or_else(|| space_id.clone());
            let targets = db.collect_weblink_enrichment_targets(
                &target_sid,
                Some(&report.imported_weblink_ids),
                dek.as_ref(),
            )?;
            if targets.is_empty() {
                None
            } else {
                Some((target_sid, targets, ep_arc, ep_val))
            }
        } else {
            None
        };
        Ok((report, enrich_pack))
    })
    .await?;

    if let Some((target_sid, targets, ep_arc, ep_val)) = enrich_pack {
        let started =
            launch_weblink_enrichment_job(app, &state, target_sid, targets, ep_arc, ep_val);
        report.weblink_enrich_job_id = started.job_id;
        report.weblink_enrich_queued = started.queued;
    }

    Ok(Some(report))
}

#[tauri::command]
pub async fn import_capacities_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    options: CapacitiesImportOptions,
) -> AppResult<Option<ImportBundleReport>> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;

    let should_enrich = options.fetch_weblink_metadata;
    let pick_folder = options.source_kind == "folder";
    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let mut dlg = rfd::FileDialog::new();
        if let Some(ref w) = parent_win {
            dlg = dlg.set_parent(w);
        }
        if pick_folder {
            Ok(dlg
                .set_title("Capacities エクスポート展開フォルダを選択")
                .pick_folder())
        } else {
            Ok(dlg
                .set_title("Capacities エクスポート (.zip) を選択")
                .add_filter("Capacities Export Archive", &["zip"])
                .pick_file())
        }
    })
    .await?;

    let Some(src) = picked else {
        return Ok(None);
    };

    let snap_params = run_blocking(&state, |rt| {
        let vmk = rt.crypto.vmk().cloned();
        let subkeys = rt.current_subkeys().ok();
        let db = rt.db()?;
        Ok(vmk.zip(subkeys).map(|(v, sub)| {
            (
                db.vault_dir.clone(),
                db.gen_name.clone(),
                db.db_path.clone(),
                db.gen_key.clone(),
                v,
                sub,
            )
        }))
    })
    .await?;
    if let Some((vdir, gen_name, db_path, gen_key, vmk, subkeys)) = snap_params {
        let _ = spawn_io(move || {
            backup::create_atomic_snapshot_detached(
                &vdir,
                &gen_name,
                &db_path,
                &gen_key,
                &vmk,
                Some(&subkeys),
                "pre_import",
            )
        })
        .await;
    }

    let pool = Arc::clone(&state.read_pool);
    let ingest_counter = Arc::clone(&state.active_ingest_count);
    ingest_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let res = run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        let ep_arc = Arc::clone(&rt.crypto.session_epoch);
        let ep_val = rt.crypto.current_epoch();
        let db = rt.db_mut()?;
        let report =
            crate::capacities_import::import_capacities_bundle(db, &src, &options, dek.as_ref())?;
        if let Ok(mut rp) = pool.lock() {
            rp.clear();
        }
        let enrich_pack = if should_enrich
            && !report.imported_weblink_ids.is_empty()
            && let Some(ref target_sid) = report.target_space_id
        {
            let targets = db.collect_weblink_enrichment_targets(
                target_sid,
                Some(&report.imported_weblink_ids),
                dek.as_ref(),
            )?;
            if targets.is_empty() {
                None
            } else {
                Some((target_sid.clone(), targets, ep_arc, ep_val))
            }
        } else {
            None
        };
        Ok((report, enrich_pack))
    })
    .await;
    ingest_counter.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);

    let (mut report, enrich_pack) = res?;
    if let Some((target_sid, targets, ep_arc, ep_val)) = enrich_pack {
        let started =
            launch_weblink_enrichment_job(app, &state, target_sid, targets, ep_arc, ep_val);
        report.weblink_enrich_job_id = started.job_id;
        report.weblink_enrich_queued = started.queued;
    }
    Ok(Some(report))
}
