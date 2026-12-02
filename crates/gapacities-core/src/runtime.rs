//! Platform-agnostic encrypted Vault Runtime, read-only connection pool, and lease/ticket stores
//! shared between Windows Desktop (`src-tauri`) and Android Native (`gapacities-android`).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::backup;
use crate::blob_store;
use crate::db::{now_iso, Database};
use crate::diagnostics;
use crate::error::{AppError, AppResult};
use crate::models::{FileDropTicketPayload, SecurityStatus};
use crate::security::{self, VaultCryptoState};
use crate::sync_primitives::HlcClock;
use crate::vault_crypto::{
    self, generate_hex_id_128, GenerationSubkeys, LockedKey, ProtectionMode, UnwrappedVaultKeys,
    VaultKeyEnvelope, GEN_DB_FILE, GEN_KEY_FILE, GEN_SUBKEYS_FILE, VAULTS_DIR_NAME,
};
use crate::win_fs;

const DROP_TICKET_TTL: Duration = Duration::from_secs(30);
const EXPORT_CONFIRM_TTL: Duration = Duration::from_secs(60);
pub const MAX_DROP_FILES_PER_BATCH: usize = 64;

struct DropTicketEntry {
    epoch: u64,
    created_at: Instant,
    paths: Vec<PathBuf>,
}

/// Bounded in-memory store for native OS file-drop tickets so raw host filesystem paths
/// are NEVER exposed to untrusted UI layers.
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

/// One-time token store for OS Save-As paths requiring explicit user security confirmation.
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

pub struct IngestCounterGuard {
    counter: Arc<AtomicUsize>,
}

impl IngestCounterGuard {
    pub fn new(counter: &Arc<AtomicUsize>) -> Self {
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

// ---------- VaultRuntime (v3) ----------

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
    fn acquire_vault_lock_and_sweep(vault_dir: &Path) -> AppResult<File> {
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

        vault_crypto::cleanup_orphaned_staging_dirs(vault_dir);
        vault_crypto::cleanup_orphaned_staging_dirs(&vault_dir.join(VAULTS_DIR_NAME));
        if let Ok(entries) = fs::read_dir(vault_dir.join(blob_store::STAGING_DIR_NAME)) {
            for e in entries.flatten() {
                let _ = fs::remove_file(e.path());
            }
        }
        Ok(lock_file)
    }

    #[allow(clippy::too_many_arguments)]
    fn initialize_first_generation(
        vault_dir: &Path,
        logical_vault_id: [u8; 16],
        hlc: &Arc<HlcClock>,
        vmk: &LockedKey,
        conf_dek: &LockedKey,
        normal_att_root: &LockedKey,
        conf_att_root: &LockedKey,
        keep_conf_unlocked: bool,
    ) -> AppResult<(String, Database)> {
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
                Some(conf_att_root.clone()),
                logical_vault_id,
                Arc::clone(hlc),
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
        let wrapped_gen = vault_crypto::wrap_generation_key(vmk, &gen_name, &gen_key)?;
        let wrapped_sub = vault_crypto::wrap_generation_subkeys(vmk, &gen_name, &subkeys)?;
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
            keep_conf_unlocked.then(|| conf_att_root.clone()),
            logical_vault_id,
            Arc::clone(hlc),
            false,
        )?;
        Ok((gen_name, db))
    }

    /// Opens the encrypted local vault on Windows (`vault-v2/`, acquiring exclusive `vault.lock`).
    pub fn open(vault_dir: &Path) -> AppResult<Self> {
        let lock_file = Self::acquire_vault_lock_and_sweep(vault_dir)?;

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
        let (gen_name, db) = Self::initialize_first_generation(
            vault_dir,
            logical_vault_id,
            &hlc,
            &vmk,
            &conf_dek,
            &normal_att_root,
            &conf_att_root,
            true,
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

    /// Opens or initializes an Android/Unix HardwareKeystore-backed vault (`StrongBox` / `TEE`).
    /// On cold start with `HardwareKeystore`, `unlock_with_hardware_secret` unlocks the Normal session
    /// while keeping `ConfidentialSession` (`conf_dek` + `conf_att_root`) locked until biometric step-up!
    pub fn open_or_create_hardware(
        vault_dir: &Path,
        hardware_secret: &[u8; 32],
        wrapped_hw_blob_b64: String,
        unlock_confidential_initially: bool,
    ) -> AppResult<Self> {
        let lock_file = Self::acquire_vault_lock_and_sweep(vault_dir)?;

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

            if rt.envelope.protection_mode == ProtectionMode::HardwareKeystore {
                let _ = rt.unlock_with_hardware_secret(hardware_secret, unlock_confidential_initially);
            }
            return Ok(rt);
        }

        let (logical_vault_id, vid_hex) = generate_hex_id_128();
        let (_, did_hex) = generate_hex_id_128();
        let vmk = LockedKey::random();
        let conf_dek = LockedKey::random();
        let normal_att_root = LockedKey::random();
        let conf_att_root = LockedKey::random();
        let envelope = VaultKeyEnvelope::new_hardware_keystore_full(
            vid_hex,
            did_hex.clone(),
            hardware_secret,
            wrapped_hw_blob_b64,
            &vmk,
            &conf_dek,
            &normal_att_root,
            &conf_att_root,
            5,
        )?;
        envelope.save(vault_dir)?;

        let hlc = Arc::new(HlcClock::new(&did_hex));
        let (gen_name, db) = Self::initialize_first_generation(
            vault_dir,
            logical_vault_id,
            &hlc,
            &vmk,
            &conf_dek,
            &normal_att_root,
            &conf_att_root,
            unlock_confidential_initially,
        )?;

        let mut crypto = VaultCryptoState::default();
        crypto.protection_mode = ProtectionMode::HardwareKeystore;
        crypto.auto_lock_minutes = 5;
        if unlock_confidential_initially {
            crypto.set_unlocked_full(UnwrappedVaultKeys {
                vmk,
                conf_dek,
                normal_att_root,
                conf_att_root,
                logical_vault_id,
                device_id: did_hex,
            });
        } else {
            crypto.set_unlocked_normal_only(vmk, normal_att_root, logical_vault_id, did_hex);
        }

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
        let vmk = self.crypto.vmk().ok_or(AppError::VaultLocked)?;
        let normal_att_root = self
            .crypto
            .normal_att_root()
            .cloned()
            .ok_or(AppError::VaultLocked)?;
        let (conf_dek, conf_att_root) = match (self.crypto.conf_key_clone(), self.crypto.conf_att_root().cloned()) {
            (Some(cd), Some(cr)) => (cd, cr),
            _ => self.envelope.unwrap_confidential_subkeys(vmk)?,
        };
        Ok(GenerationSubkeys {
            logical_vault_id: self.crypto.logical_vault_id,
            conf_dek,
            normal_att_root,
            conf_att_root,
        })
    }

    /// O(1) cold-boot generation open: relies on SQLite3MC page-1 Poly1305 authentication.
    pub fn try_open_active_generation(&mut self) {
        let (Some(vmk), Some(norm_root)) = (
            self.crypto.vmk().cloned(),
            self.crypto.normal_att_root().cloned(),
        ) else {
            return;
        };
        let conf_root = self.crypto.conf_att_root().cloned();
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
                diagnostics::log_event("INFO", "vault", "Opened active encrypted generation");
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

    /// Step-up unlock of `ConfidentialSession` (`conf_dek` + `conf_att_root`) after biometric/passphrase verification.
    pub fn unlock_confidential_session(&mut self) -> AppResult<SecurityStatus> {
        self.crypto.require_unlocked()?;
        let vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let (conf_dek, conf_att_root) = self.envelope.unwrap_confidential_subkeys(&vmk)?;
        if let Some(db) = self.db.as_mut() {
            db.conf_att_root = Some(conf_att_root.clone());
        }
        self.crypto.unlock_confidential_session(conf_dek, conf_att_root);
        self.security_status()
    }

    /// Immediately zeroize `ConfidentialSession` keys while keeping Normal vault/sync unlocked.
    pub fn lock_confidential_session(&mut self) -> AppResult<SecurityStatus> {
        if let Some(db) = self.db.as_mut() {
            db.conf_att_root = None;
        }
        self.crypto.lock_confidential_session();
        self.security_status()
    }

    /// Unlock `HardwareKeystore`-protected vault using the 32-byte secret unsealed by StrongBox/TEE.
    pub fn unlock_with_hardware_secret(
        &mut self,
        hardware_secret: &[u8; 32],
        unlock_confidential: bool,
    ) -> AppResult<SecurityStatus> {
        self.crypto.check_rate_limit()?;
        if unlock_confidential {
            match self.envelope.unwrap_hardware_keystore_full(hardware_secret) {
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
        } else {
            match self
                .envelope
                .unwrap_hardware_keystore_normal_only(hardware_secret)
            {
                Ok((vmk, norm_root, vid)) => {
                    let did = self.envelope.device_id.clone();
                    self.crypto
                        .set_unlocked_normal_only(vmk, norm_root, vid, did);
                    self.persist_envelope()?;
                    if self.db.is_none() {
                        self.try_open_active_generation();
                    } else if let Some(db) = self.db.as_mut() {
                        db.conf_att_root = None;
                    }
                    self.security_status()
                }
                Err(AppError::AuthenticationFailed) => {
                    self.record_failed_unlock();
                    Err(AppError::AuthenticationFailed)
                }
                Err(e) => Err(e),
            }
        }
    }

    /// Unlock `HardwareTwoFactor` (`StrongBox AES-256-GCM × Argon2id`) vault.
    pub fn unlock_hardware_two_factor(
        &mut self,
        passphrase: &str,
        hardware_secret: &[u8; 32],
    ) -> AppResult<SecurityStatus> {
        self.crypto.check_rate_limit()?;
        match self
            .envelope
            .verify_and_unwrap_hardware_two_factor_full(passphrase, hardware_secret)
        {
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

    /// Enable `HardwareTwoFactor` (`StrongBox AES-256-GCM × Argon2id`) on an unlocked vault.
    pub fn enable_hardware_two_factor(
        &mut self,
        passphrase: &str,
        hardware_secret: &[u8; 32],
        wrapped_hw_blob_b64: String,
        auto_lock_minutes: u32,
    ) -> AppResult<SecurityStatus> {
        self.crypto.require_unlocked()?;
        let vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let subkeys = self.current_subkeys()?;
        let next_env = self.envelope.with_hardware_two_factor(
            &vmk,
            &subkeys.conf_dek,
            passphrase,
            hardware_secret,
            wrapped_hw_blob_b64,
            auto_lock_minutes,
        )?;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;
        self.crypto.protection_mode = ProtectionMode::HardwareTwoFactor;
        self.crypto.auto_lock_minutes = auto_lock_minutes.min(240);
        self.crypto.set_unlocked_full(UnwrappedVaultKeys {
            vmk,
            conf_dek: subkeys.conf_dek,
            normal_att_root: subkeys.normal_att_root.clone(),
            conf_att_root: subkeys.conf_att_root.clone(),
            logical_vault_id: subkeys.logical_vault_id,
            device_id: self.envelope.device_id.clone(),
        });
        if let Some(db) = self.db.as_mut() {
            db.conf_att_root = Some(subkeys.conf_att_root);
        }
        self.security_status()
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

    pub fn persist_envelope(&mut self) -> AppResult<()> {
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
            confidential_locked: self.crypto.is_locked() || self.crypto.is_confidential_locked(),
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
            ProtectionMode::Dpapi | ProtectionMode::HardwareKeystore => self.crypto.protection_mode,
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
                ProtectionMode::Dpapi | ProtectionMode::HardwareKeystore => {
                    ProtectionMode::Passphrase
                }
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
            ProtectionMode::Dpapi | ProtectionMode::HardwareKeystore => ProtectionMode::Passphrase,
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
            conf_att_root: subkeys.conf_att_root.clone(),
            logical_vault_id: subkeys.logical_vault_id,
            device_id: self.envelope.device_id.clone(),
        });
        if let Some(db) = self.db.as_mut() {
            db.conf_att_root = Some(subkeys.conf_att_root);
        }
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

    pub fn apply_unlocked_keys(&mut self, keys: UnwrappedVaultKeys) -> AppResult<()> {
        let conf_root = keys.conf_att_root.clone();
        self.crypto.set_unlocked_full(keys);
        self.persist_envelope()?;
        if self.db.is_none() {
            self.try_open_active_generation();
        } else if let Some(db) = self.db.as_mut() {
            db.conf_att_root = Some(conf_root);
        }
        Ok(())
    }

    pub fn record_failed_unlock(&mut self) {
        let (attempts, until) = self.crypto.record_failed_attempt();
        self.envelope.failed_attempts = attempts;
        self.envelope.lockout_until_epoch = until;
        let _ = self.persist_envelope();
    }

    pub fn disable_passphrase(&mut self, current_passphrase: &str) -> AppResult<SecurityStatus> {
        self.disable_passphrase_with_confirmation(current_passphrase, false)
    }

    pub fn disable_passphrase_with_confirmation(
        &mut self,
        current_passphrase: &str,
        confirm_declassify: bool,
    ) -> AppResult<SecurityStatus> {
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
        self.finish_disable_passphrase_with_confirmation(keys, confirm_declassify)
    }

    pub fn finish_disable_passphrase(&mut self, keys: UnwrappedVaultKeys) -> AppResult<SecurityStatus> {
        self.finish_disable_passphrase_with_confirmation(keys, false)
    }

    /// Disables vault passphrase protection ONLY if either zero Confidential objects exist OR
    /// `confirm_declassify == true` was explicitly confirmed by the user (preventing silent downgrade
    /// of Confidential objects into the Normal sync channel).
    pub fn finish_disable_passphrase_with_confirmation(
        &mut self,
        keys: UnwrappedVaultKeys,
        confirm_declassify: bool,
    ) -> AppResult<SecurityStatus> {
        let vmk = keys.vmk.clone();
        let conf_dek = keys.conf_dek.clone();
        let dek_copy = *conf_dek.as_bytes();
        self.crypto.set_unlocked_full(keys.clone());
        if self.db.is_none() {
            self.try_open_active_generation();
        }

        if let Some(db) = self.db.as_mut() {
            let conf_ids: Vec<String> = {
                let mut stmt = db
                    .conn
                    .prepare("SELECT id FROM objects WHERE is_confidential = 1")?;
                stmt.query_map([], |r| r.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            if !conf_ids.is_empty() && !confirm_declassify {
                return Err(AppError::Validation(format!(
                    "機密オブジェクトが {} 件存在するため、パスフレーズ保護を自動解除できません（同期チャネルへの意図しない平文化・降格を防止しました）。先に機密指定を解除するか、機密解除確認を有効にしてください。",
                    conf_ids.len()
                )));
            }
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
        let conf_root = self.crypto.conf_att_root().cloned();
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
