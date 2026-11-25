use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde_json::Value;
use tauri::{webview::Color, Manager, State, WebviewWindow};
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::backup;
use crate::blob_store;
use crate::db::{now_iso, Database};
use crate::diagnostics;
use crate::error::{AppError, AppResult};
use crate::graph;
use crate::models::*;
use crate::security::{self, VaultCryptoState};
use crate::vault_crypto::{
    self, LockedKey, ProtectionMode, VaultKeyEnvelope, GEN_DB_FILE, GEN_KEY_FILE, VAULTS_DIR_NAME,
};
use crate::weblink;

pub struct VaultRuntime {
    pub vault_dir: PathBuf,
    _lock_file: File,
    pub envelope: VaultKeyEnvelope,
    pub crypto: VaultCryptoState,
    pub active_gen: Option<String>,
    pub db: Option<Database>,
    pub recovery_error: Option<String>,
}

impl VaultRuntime {
    /// Opens the encrypted local vault (acquiring exclusive `vault.lock` for the full process lifetime,
    /// including while locked or in recovery mode).
    /// - Fresh vault -> generates random 256-bit VMK & ConfDEK, wraps in DPAPI envelope, seeds encrypted DB.
    /// - Existing `vault.key.json` -> auto-opens in DPAPI mode (entering Recovery Mode if DB is damaged); stays locked (DB closed!) in Passphrase / TwoFactor modes.
    pub fn open(vault_dir: &Path) -> AppResult<Self> {
        vault_crypto::validate_local_disk_path(vault_dir)?;
        fs::create_dir_all(vault_dir)?;
        fs::create_dir_all(vault_dir.join(VAULTS_DIR_NAME))?;

        // Acquire exclusive single-instance OS lock on vault/vault.lock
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

        // Clean up any orphaned `.tmp*` staging dirs left by prior abrupt crashes
        vault_crypto::cleanup_orphaned_staging_dirs(vault_dir);
        vault_crypto::cleanup_orphaned_staging_dirs(&vault_dir.join(VAULTS_DIR_NAME));

        if let Some(envelope) = VaultKeyEnvelope::load(vault_dir)? {
            let mut crypto = VaultCryptoState::default();
            crypto.protection_mode = envelope.protection_mode;
            crypto.auto_lock_minutes = envelope.auto_lock_minutes;
            crypto.restore_persisted_lockout(
                envelope.failed_attempts,
                envelope.lockout_until_epoch,
            );

            let mut rt = Self {
                vault_dir: vault_dir.to_path_buf(),
                _lock_file: lock_file,
                envelope,
                crypto,
                active_gen: None,
                db: None,
                recovery_error: None,
            };

            if rt.envelope.protection_mode == ProtectionMode::Dpapi {
                match rt.envelope.unwrap_dpapi() {
                    Ok((vmk, conf_dek)) => {
                        rt.crypto.set_unlocked_keys(vmk, conf_dek);
                        rt.try_open_active_generation();
                    }
                    Err(e) => {
                        rt.recovery_error = Some(e.to_string());
                    }
                }
            }
            return Ok(rt);
        }

        // Brand-new vault: create random 256-bit VMK & ConfDEK, wrap with DPAPI, seed encrypted generation
        let vmk = LockedKey::random();
        let conf_dek = LockedKey::random();
        let envelope = VaultKeyEnvelope::new_dpapi(&vmk, &conf_dek, 15)?;
        envelope.save(vault_dir)?;

        let vaults_dir = vault_dir.join(VAULTS_DIR_NAME);
        let gen_name = vault_crypto::new_generation_name("live");
        let gen_key = LockedKey::random();
        let media_key = blob_store::derive_media_key(&vmk);
        let staging = TempDir::new_in(&vaults_dir)?;
        let staging_db = staging.path().join(GEN_DB_FILE);

        {
            let db = Database::open_encrypted(
                vault_dir,
                &staging_db,
                gen_name.clone(),
                gen_key.clone(),
                media_key.clone(),
                true,
            )?;
            vault_crypto::verify_sqlite_integrity(&db.conn)?;
        }

        let wrapped_gen = vault_crypto::wrap_generation_key(&vmk, &gen_name, &gen_key)?;
        vault_crypto::atomic_write_file(&staging.path().join(GEN_KEY_FILE), wrapped_gen.as_bytes())?;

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
            media_key,
            false,
        )?;

        let mut crypto = VaultCryptoState::default();
        crypto.protection_mode = ProtectionMode::Dpapi;
        crypto.auto_lock_minutes = 15;
        crypto.set_unlocked_keys(vmk, conf_dek);

        Ok(Self {
            vault_dir: vault_dir.to_path_buf(),
            _lock_file: lock_file,
            envelope,
            crypto,
            active_gen: Some(gen_name),
            db: Some(db),
            recovery_error: None,
        })
    }

    fn try_open_active_generation(&mut self) {
        let Some(vmk) = self.crypto.vmk().cloned() else {
            return;
        };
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
            let media_key = blob_store::derive_media_key(&vmk);
            let db = Database::open_encrypted(
                &self.vault_dir,
                &db_path,
                gen_name.clone(),
                gen_key,
                media_key,
                false,
            )?;
            let ok: String = db
                .conn
                .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
            if !ok.eq_ignore_ascii_case("ok") {
                return Err(AppError::Integrity(format!(
                    "データベースの破損を検出しました: {ok}"
                )));
            }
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
                diagnostics::log_event("ERROR", "vault", &format!("Entered recovery mode: {}", e.code()));
                self.db = None;
                self.recovery_error = Some(e.to_string());
            }
        }
    }

    /// Close the SQLite connection immediately (purging decrypted page cache) and zeroize all RAM keys.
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
            AppError::Integrity(
                err_msg.unwrap_or_else(|| {
                    "データベースを開けません。リカバリ画面から復元してください。".into()
                }),
            )
        })
    }

    /// Return cloned parameters for a detached read-only background auto-snapshot if due,
    /// allowing callers to drop the runtime mutex immediately before copying.
    pub fn detached_auto_snapshot_params(
        &self,
    ) -> Option<(PathBuf, String, PathBuf, LockedKey, LockedKey)> {
        let (Some(db), Some(vmk), Some(active_gen)) =
            (self.db.as_ref(), self.crypto.vmk(), self.active_gen.as_deref())
        else {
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
            db_encryption_cipher: "ChaCha20-Poly1305".into(),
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
        let (vmk, conf_dek) = match self.envelope.verify_and_unwrap_passphrase(current_passphrase) {
            Ok(pair) => pair,
            Err(AppError::AuthenticationFailed) => {
                self.record_failed_unlock();
                return Err(AppError::AuthenticationFailed);
            }
            Err(e) => return Err(e),
        };
        let next_env = self.envelope.with_passphrase(
            &vmk,
            &conf_dek,
            new_passphrase,
            auto_lock_minutes,
            target_mode == ProtectionMode::TwoFactor,
        )?;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;
        self.crypto.protection_mode = target_mode;
        self.crypto.auto_lock_minutes = auto_lock_minutes.min(240);
        self.apply_unlocked_keys(vmk, conf_dek)?;
        diagnostics::log_event("INFO", "security", "Passphrase rotated cleanly");
        self.security_status()
    }

    /// Unlock & recover a locked/DPAPI-lost vault using the offline 160-bit Recovery Key.
    /// Optionally sets a new passphrase right away (or reverts to local DPAPI if `None`).
    pub fn recover_with_key(
        &mut self,
        recovery_key: &str,
        new_passphrase: Option<&str>,
        protection_mode: Option<&str>,
    ) -> AppResult<SecurityStatus> {
        self.crypto.check_rate_limit()?;
        let (vmk, conf_dek) = match self.envelope.unwrap_with_recovery_key(recovery_key) {
            Ok(pair) => pair,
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
                &vmk,
                &conf_dek,
                new_pass,
                self.crypto.auto_lock_minutes,
                target_mode == ProtectionMode::TwoFactor,
            )?
        } else {
            self.envelope.with_dpapi(&vmk, &conf_dek)?
        };
        let next_mode = next_env.protection_mode;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;
        self.crypto.protection_mode = next_mode;
        self.apply_unlocked_keys(vmk, conf_dek)?;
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
        let conf_dek = self
            .crypto
            .conf_key_clone()
            .ok_or(AppError::VaultLocked)?;

        let next_env = self.envelope.with_passphrase(
            &vmk,
            &conf_dek,
            passphrase,
            auto_lock_minutes,
            target_mode == ProtectionMode::TwoFactor,
        )?;
        next_env.save(&self.vault_dir)?;
        self.envelope = next_env;

        self.crypto.protection_mode = target_mode;
        self.crypto.auto_lock_minutes = auto_lock_minutes.min(240);
        self.crypto.set_unlocked_keys(vmk, conf_dek);
        self.security_status()
    }

    pub fn unlock(&mut self, passphrase: &str) -> AppResult<SecurityStatus> {
        if !self.crypto.protection_mode.requires_passphrase() {
            return self.security_status();
        }
        self.crypto.check_rate_limit()?;

        match self.envelope.verify_and_unwrap_passphrase(passphrase) {
            Ok((vmk, conf_dek)) => {
                self.apply_unlocked_keys(vmk, conf_dek)?;
                self.security_status()
            }
            Err(AppError::AuthenticationFailed) => {
                self.record_failed_unlock();
                Err(AppError::AuthenticationFailed)
            }
            Err(e) => Err(e),
        }
    }

    fn apply_unlocked_keys(&mut self, vmk: LockedKey, conf_dek: LockedKey) -> AppResult<()> {
        self.crypto.set_unlocked_keys(vmk, conf_dek);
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
        let (vmk, conf_dek) = match self.envelope.verify_and_unwrap_passphrase(current_passphrase) {
            Ok(pair) => pair,
            Err(AppError::AuthenticationFailed) => {
                self.record_failed_unlock();
                return Err(AppError::AuthenticationFailed);
            }
            Err(e) => return Err(e),
        };
        self.finish_disable_passphrase(vmk, conf_dek)
    }

    fn finish_disable_passphrase(
        &mut self,
        vmk: LockedKey,
        conf_dek: LockedKey,
    ) -> AppResult<SecurityStatus> {
        // Ensure active DB is open without redundantly reopening if already open
        self.crypto.set_unlocked_keys(vmk.clone(), conf_dek.clone());
        if self.db.is_none() {
            self.try_open_active_generation();
        }
        let dek_copy = *conf_dek.as_bytes();

        // Decrypt second-layer confidential fields cleanly (while keeping full-DB ChaCha20-Poly1305 encryption ON!)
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
        self.crypto.set_unlocked_keys(vmk, conf_dek);
        self.security_status()
    }

    pub fn activate_generation(&mut self, new_gen: String, new_key: LockedKey) -> AppResult<()> {
        let vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let media_key = blob_store::derive_media_key(&vmk);
        let db_path = self
            .vault_dir
            .join(VAULTS_DIR_NAME)
            .join(&new_gen)
            .join(GEN_DB_FILE);
        // Drop old DB handle cleanly before switching
        self.db = None;
        let db = Database::open_encrypted(
            &self.vault_dir,
            &db_path,
            new_gen.clone(),
            new_key,
            media_key,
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
        let (new_gen, new_key) =
            backup::restore_snapshot_generation(&self.vault_dir, self.db.as_ref(), &vmk, gen_name)?;
        diagnostics::log_event("INFO", "backup", "Restored snapshot generation");
        self.activate_generation(new_gen, new_key)
    }

    pub fn activate_staged_gcap_import(
        &mut self,
        staged: backup::StagedGcapImport,
        minted_recovery_vmk: Option<LockedKey>,
    ) -> AppResult<()> {
        // Allow importing a `.gcap` backup even in Recovery Mode (if VMK was lost due to DPAPI profile loss,
        // use the pre-minted recovery VMK whose derived media_key already encrypted the staged CAS blobs!)
        let (vmk, target_conf_opt, minted_recovery) = if let Some(existing_vmk) =
            self.crypto.vmk().cloned()
        {
            let existing_conf = self.crypto.dek().copied();
            (existing_vmk, existing_conf, false)
        } else if self.recovery_error.is_some() && !self.crypto.protection_mode.requires_passphrase()
        {
            let fresh_vmk = minted_recovery_vmk.unwrap_or_else(LockedKey::random);
            (fresh_vmk, None, true)
        } else {
            self.crypto.require_unlocked()?;
            let existing_vmk = self.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
            let existing_conf = self.crypto.dek().copied();
            (existing_vmk, existing_conf, false)
        };

        let (new_gen, new_key, effective_conf) = backup::activate_staged_gcap(
            &self.vault_dir,
            self.db.as_ref(),
            &vmk,
            target_conf_opt.as_ref(),
            staged,
        )?;

        if minted_recovery {
            let fresh_env = VaultKeyEnvelope::new_dpapi(
                &vmk,
                &effective_conf,
                self.crypto.auto_lock_minutes,
            )?;
            fresh_env.save(&self.vault_dir)?;
            self.envelope = fresh_env;
            self.crypto.set_unlocked_keys(vmk, effective_conf);
        }

        diagnostics::log_event("INFO", "backup", "Activated staged .gcap v5 import");
        self.activate_generation(new_gen, new_key)
    }

    pub fn import_encrypted_vault(&mut self, src_path: &Path, passphrase: &str) -> AppResult<()> {
        let (target_vmk, minted) = if let Some(v) = self.crypto.vmk().cloned() {
            (v, None)
        } else {
            let fresh = LockedKey::random();
            (fresh.clone(), Some(fresh))
        };
        let target_media_key = blob_store::derive_media_key(&target_vmk);
        let staged =
            backup::stage_decrypted_gcap(&self.vault_dir, &target_media_key, src_path, passphrase)?;
        self.activate_staged_gcap_import(staged, minted)
    }
}

/// Small pool of WAL read-only encrypted SQLite connections keyed by active generation.
/// Enables concurrent reads (images, search, graph, dashboard, calendar) alongside writes while
/// guaranteeing immediate purge of every decrypted SQLite page cache on lock or generation switch.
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
        _ => Color(26, 26, 29, 255), // dark-dimmed default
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
        if !was_locked
            && rt.crypto.is_locked()
            && let Ok(mut rp) = pool.lock()
        {
            rp.clear();
        }
        res
    })
    .await
    .map_err(|e| AppError::Io(format!("Background worker failed: {e}")))?
}

/// Execute a read-only database query on a pooled WAL read-only connection without holding `AppState.inner`!
/// Acquires `state.inner` only for microseconds to verify unlock status & snapshot generation metadata.
async fn run_read_query<T, F>(state: &State<'_, AppState>, f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&Database, Option<&[u8; 32]>) -> AppResult<T> + Send + 'static,
{
    let arc = Arc::clone(&state.inner);
    let pool = Arc::clone(&state.read_pool);
    let gate = Arc::clone(&state.init_gate);
    tauri::async_runtime::spawn_blocking(move || {
        wait_for_runtime_init(&gate)?;
        let (vault_dir, gen_name, db_path, gen_key, media_key, dek) = {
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
            }
            rt.crypto.require_unlocked()?;
            let db = rt.db.as_ref().ok_or_else(|| {
                AppError::Integrity(
                    rt.recovery_error
                        .clone()
                        .unwrap_or_else(|| "データベースを開けません。リカバリ画面から復元してください。".into()),
                )
            })?;
            (
                rt.vault_dir.clone(),
                db.gen_name.clone(),
                db.db_path.clone(),
                db.gen_key.clone(),
                db.media_key.clone(),
                rt.crypto.dek().copied(),
            )
        };

        // Check out a cached read-only connection for this generation, or open one quickly (`raw:bin:` = ~0.2ms)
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
            Some(db) => db,
            None => {
                let conn =
                    vault_crypto::open_encrypted_connection(&db_path, gen_key.as_bytes(), true)?;
                Database {
                    conn,
                    db_path,
                    vault_dir,
                    gen_name: gen_name.clone(),
                    gen_key,
                    media_key,
                }
            }
        };

        let result = f(&ro_db, dek.as_ref());

        // Return connection to pool only if the vault wasn't locked or switched while the query ran
        if let Ok(mut rp) = pool.lock()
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
    let (envelope_snap, vmk, conf_dek) = run_blocking(&state, |rt| {
        if rt.crypto.protection_mode.requires_passphrase() {
            rt.crypto.require_unlocked()?;
        }
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
        let conf_dek = rt.crypto.conf_key_clone().ok_or(AppError::VaultLocked)?;
        Ok((rt.envelope.clone(), vmk, conf_dek))
    })
    .await?;

    // Run CPU-heavy Argon2id outside the global runtime mutex!
    let vmk_for_kdf = vmk.clone();
    let conf_for_kdf = conf_dek.clone();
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
        rt.crypto.set_unlocked_keys(vmk, conf_dek);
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

    // Run Argon2id verification completely outside the global runtime mutex!
    let unwrap_res = spawn_io(move || Ok(envelope_snap.verify_and_unwrap_passphrase(&passphrase))).await?;

    run_blocking(&state, move |rt| match unwrap_res {
        Ok((vmk, conf_dek)) => {
            rt.apply_unlocked_keys(vmk, conf_dek)?;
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
    run_blocking(&state, move |rt| {
        if let Ok(mut rp) = pool.lock() {
            rp.clear();
        }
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
        spawn_io(move || Ok(envelope_snap.verify_and_unwrap_passphrase(&current_passphrase)))
            .await?;

    run_blocking(&state, move |rt| match unwrap_res {
        Ok((vmk, conf_dek)) => rt.finish_disable_passphrase(vmk, conf_dek),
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

    // Perform both Argon2id verification and new-passphrase wrapping outside the global mutex!
    let kdf_result = spawn_io(move || {
        match envelope_snap.verify_and_unwrap_passphrase(&current_passphrase) {
            Ok((vmk, conf_dek)) => {
                let next_env = envelope_snap.with_passphrase(
                    &vmk,
                    &conf_dek,
                    &new_passphrase,
                    auto_lock_minutes,
                    target_mode == ProtectionMode::TwoFactor,
                )?;
                Ok(Ok((next_env, vmk, conf_dek)))
            }
            Err(AppError::AuthenticationFailed) => Ok(Err(AppError::AuthenticationFailed)),
            Err(e) => Err(e),
        }
    })
    .await?;

    run_blocking(&state, move |rt| match kdf_result {
        Ok((next_env, vmk, conf_dek)) => {
            next_env.save(&rt.vault_dir)?;
            rt.envelope = next_env;
            rt.crypto.protection_mode = target_mode;
            rt.crypto.auto_lock_minutes = auto_lock_minutes.min(240);
            rt.apply_unlocked_keys(vmk, conf_dek)?;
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
        match envelope_snap.unwrap_with_recovery_key(&recovery_key) {
            Ok((vmk, conf_dek)) => {
                let next_env = if let Some(ref np) = new_passphrase {
                    let target_mode = match ProtectionMode::from_str_opt(target_mode_opt.as_deref())? {
                        ProtectionMode::Dpapi => ProtectionMode::Passphrase,
                        other => other,
                    };
                    envelope_snap.with_passphrase(
                        &vmk,
                        &conf_dek,
                        np,
                        auto_lock_minutes,
                        target_mode == ProtectionMode::TwoFactor,
                    )?
                } else {
                    envelope_snap.with_dpapi(&vmk, &conf_dek)?
                };
                Ok(Ok((next_env, vmk, conf_dek)))
            }
            Err(AppError::AuthenticationFailed) => Ok(Err(AppError::AuthenticationFailed)),
            Err(e) => Err(e),
        }
    })
    .await?;

    let pool = Arc::clone(&state.read_pool);
    run_blocking(&state, move |rt| match rec_result {
        Ok((next_env, vmk, conf_dek)) => {
            if let Ok(mut rp) = pool.lock() {
                rp.clear();
            }
            let next_mode = next_env.protection_mode;
            next_env.save(&rt.vault_dir)?;
            rt.envelope = next_env;
            rt.crypto.protection_mode = next_mode;
            rt.apply_unlocked_keys(vmk, conf_dek)?;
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
    run_read_query(&state, move |db, dek| {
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

// ---------- Objects & Blocks ----------

#[tauri::command]
pub async fn list_objects(
    state: State<'_, AppState>,
    filter: ListObjectsFilter,
) -> AppResult<Vec<ObjectSummary>> {
    run_read_query(&state, move |db, dek| db.list_objects(filter, dek)).await
}

#[tauri::command]
pub async fn get_object_detail(
    state: State<'_, AppState>,
    object_id: String,
) -> AppResult<ObjectDetail> {
    run_read_query(&state, move |db, dek| db.get_object_detail(&object_id, dek)).await
}

#[tauri::command]
pub async fn create_object(
    state: State<'_, AppState>,
    input: CreateObjectInput,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.create_object(input, dek.as_ref())
    })
    .await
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
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?
            .set_object_confidential(&object_id, confidential, dek.as_ref())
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
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?.purge_object(&object_id, dek.as_ref())
    })
    .await
}

// ---------- Object Revision History & Templates ----------

#[tauri::command]
pub async fn list_object_revisions(
    state: State<'_, AppState>,
    object_id: String,
) -> AppResult<Vec<ObjectRevision>> {
    run_read_query(&state, move |db, dek| {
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
pub async fn list_templates(
    state: State<'_, AppState>,
    space_id: String,
    type_id: Option<String>,
) -> AppResult<Vec<ObjectTemplate>> {
    run_blocking(&state, move |rt| rt.db()?.list_templates(&space_id, type_id.as_deref())).await
}

#[tauri::command]
pub async fn upsert_template(
    state: State<'_, AppState>,
    input: UpsertTemplateInput,
) -> AppResult<ObjectTemplate> {
    run_blocking(&state, move |rt| rt.db_mut()?.upsert_template(input)).await
}

#[tauri::command]
pub async fn delete_template(state: State<'_, AppState>, template_id: String) -> AppResult<()> {
    run_blocking(&state, move |rt| rt.db_mut()?.delete_template(&template_id)).await
}

#[tauri::command]
pub async fn create_object_from_template(
    state: State<'_, AppState>,
    template_id: String,
    title_override: Option<String>,
) -> AppResult<ObjectDetail> {
    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        rt.db_mut()?
            .create_object_from_template(&template_id, title_override, dek.as_ref())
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
    run_read_query(&state, move |db, dek| {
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
    run_read_query(&state, move |db, dek| {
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
    run_read_query(&state, move |db, dek| {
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
    run_read_query(&state, move |db, dek| db.list_tasks(&space_id, dek)).await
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
) -> AppResult<GraphPayload> {
    run_read_query(&state, move |db, dek| {
        graph::build_graph(
            db,
            &space_id,
            center_object_id.as_deref(),
            include_tags,
            include_daily,
            dek,
        )
    })
    .await
}

// ---------- Local Media (Encrypted SQLite BLOBs + Zero-Base64 Binary IPC) ----------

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
    vault_crypto::validate_local_disk_path(&path)?;

    let (filename, bytes) = spawn_io(move || {
        let meta = std::fs::metadata(&path)?;
        if meta.len() == 0 || meta.len() > security::MAX_MEDIA_BYTES as u64 {
            return Err(AppError::Validation(
                "画像ファイルサイズが上限（25 MiB）を超えているか空です。".into(),
            ));
        }
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image.png")
            .to_string();
        let bytes = std::fs::read(&path)?;
        Ok((filename, bytes))
    })
    .await?;

    run_blocking(&state, move |rt| {
        let payload = rt.db_mut()?.store_image_asset(&space_id, &filename, &bytes)?;
        Ok(Some(payload))
    })
    .await
}

#[tauri::command]
pub async fn get_image_asset(
    state: State<'_, AppState>,
    media_id: String,
) -> AppResult<MediaAssetPayload> {
    run_read_query(&state, move |db, _| db.load_image_asset(&media_id)).await
}

/// Stream raw encrypted image bytes directly via Tauri binary IPC (`application/octet-stream`),
/// completely eliminating Base64 encoding/decoding and JSON serialization overhead!
/// Packet layout: [u32 BE meta_json_len][meta_json_utf8][raw_image_bytes]
#[tauri::command]
pub async fn get_image_binary(
    state: State<'_, AppState>,
    media_id: String,
) -> AppResult<tauri::ipc::Response> {
    let packet = run_read_query(&state, move |db, _| {
        let (filename, mime_type, size_bytes, sha256, bytes) = db.load_image_bytes(&media_id)?;
        let meta = MediaAssetPayload {
            id: media_id,
            filename,
            mime_type,
            size_bytes,
            sha256,
        };
        let meta_bytes = serde_json::to_vec(&meta)?;
        let mut packet = Vec::with_capacity(4 + meta_bytes.len() + bytes.len());
        packet.extend_from_slice(&(meta_bytes.len() as u32).to_be_bytes());
        packet.extend_from_slice(&meta_bytes);
        packet.extend_from_slice(&bytes);
        Ok(packet)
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
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;
    let max_b64_len = (security::MAX_MEDIA_BYTES / 3 + 2) * 4 + 64;
    if bytes_base64.len() > max_b64_len {
        return Err(AppError::Validation(
            "画像データサイズが上限（25 MiB）を超えています。".into(),
        ));
    }
    let bytes = spawn_io(move || {
        B64.decode(bytes_base64.trim())
            .map_err(|_| AppError::Validation("画像データのBase64デコードに失敗しました。".into()))
    })
    .await?;

    run_blocking(&state, move |rt| {
        rt.db_mut()?.store_image_asset(&space_id, &filename, &bytes)
    })
    .await
}

// ---------- Weblink Metadata & Safe External URL ----------

#[tauri::command]
pub async fn fetch_url_metadata(
    state: State<'_, AppState>,
    url: String,
) -> AppResult<WeblinkMetadata> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;
    weblink::fetch_url_metadata(&url).await
}

#[tauri::command]
pub async fn open_external_url(state: State<'_, AppState>, url: String) -> AppResult<()> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;
    spawn_io(move || weblink::open_external_url(&url)).await
}

// ---------- Data Safety, Backups, Recovery, Export & Import ----------

#[tauri::command]
pub async fn get_vault_health(state: State<'_, AppState>) -> AppResult<VaultHealthReport> {
    let (vault_dir, gen_name, db_path, gen_key) = run_blocking(&state, |rt| {
        let db = rt.db()?;
        Ok((
            db.vault_dir.clone(),
            db.gen_name.clone(),
            db.db_path.clone(),
            db.gen_key.clone(),
        ))
    })
    .await?;
    // Run full PRAGMA integrity_check on a detached read-only connection without locking UI!
    spawn_io(move || backup::verify_vault_health_detached(&vault_dir, &gen_name, &db_path, &gen_key))
        .await
}

#[tauri::command]
pub async fn create_snapshot(
    state: State<'_, AppState>,
    tag: Option<String>,
) -> AppResult<BackupSnapshotInfo> {
    let (vault_dir, gen_name, db_path, gen_key, vmk) = run_blocking(&state, |rt| {
        rt.crypto.require_unlocked()?;
        let vmk = rt.crypto.vmk().cloned().ok_or(AppError::VaultLocked)?;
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
    let tag_str = tag.unwrap_or_else(|| "manual".to_string());
    spawn_io(move || {
        backup::create_atomic_snapshot_detached(
            &vault_dir, &gen_name, &db_path, &gen_key, &vmk, &tag_str,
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
        // Accessible even in Recovery Mode so users can pick a healthy generation to restore!
        if rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        Ok((rt.vault_dir.clone(), rt.active_gen.clone()))
    })
    .await?;
    let verify = verify_hashes.unwrap_or(false);
    // Run filesystem metadata scan / optional SHA-256 hashing completely outside the global mutex!
    spawn_io(move || backup::list_snapshots_ex(&vault_dir, active_gen.as_deref(), verify)).await
}

#[tauri::command]
pub async fn restore_snapshot(state: State<'_, AppState>, filename: String) -> AppResult<()> {
    let pool = Arc::clone(&state.read_pool);
    run_blocking(&state, move |rt| {
        if let Ok(mut rp) = pool.lock() {
            rp.clear();
        }
        rt.restore_snapshot(&filename)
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
            .set_title("暗号化バックアップを保存 (.gcap — 全DB＋画像＋機密鍵暗号化)")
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

    let (vault_dir, db_path, gen_key, media_key, conf_dek) = run_blocking(&state, |rt| {
        rt.crypto.require_unlocked()?;
        let conf_dek = rt.crypto.conf_key_clone().ok_or(AppError::VaultLocked)?;
        let db = rt.db()?;
        Ok((
            db.vault_dir.clone(),
            db.db_path.clone(),
            db.gen_key.clone(),
            db.media_key.clone(),
            conf_dek,
        ))
    })
    .await?;

    // Stream detached online backup + Argon2id + chunked AES-GCM (.gcap v5 + CAS blobs) outside global mutex!
    spawn_io(move || {
        backup::export_encrypted_vault_detached(
            &vault_dir,
            &db_path,
            &gen_key,
            &media_key,
            &conf_dek,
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
    let (vault_dir, target_media_key, minted_recovery_vmk) = run_blocking(&state, |rt| {
        if rt.crypto.is_locked() && rt.recovery_error.is_none() {
            return Err(AppError::VaultLocked);
        }
        let (vmk, minted) = if let Some(v) = rt.crypto.vmk().cloned() {
            (v, None)
        } else {
            let fresh = LockedKey::random();
            (fresh.clone(), Some(fresh))
        };
        Ok((
            rt.vault_dir.clone(),
            blob_store::derive_media_key(&vmk),
            minted,
        ))
    })
    .await?;

    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let mut dlg = rfd::FileDialog::new()
            .set_title("暗号化バックアップを復元 (.gcap)")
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

    // Stream-decrypt & re-encrypt bundled CAS blobs completely outside the global mutex!
    let staged = spawn_io(move || {
        backup::stage_decrypted_gcap(&vault_dir, &target_media_key, &src, &passphrase)
    })
    .await?;

    let pool = Arc::clone(&state.read_pool);
    run_blocking(&state, move |rt| {
        if let Ok(mut rp) = pool.lock() {
            rp.clear();
        }
        rt.activate_staged_gcap_import(staged, minted_recovery_vmk)?;
        Ok(true)
    })
    .await
}

#[tauri::command]
pub async fn export_markdown_dialog(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    space_id: String,
) -> AppResult<Option<usize>> {
    run_blocking(&state, |rt| rt.crypto.require_unlocked()).await?;

    let parent_win = app.get_webview_window("main");
    let picked = spawn_io(move || {
        let mut dlg = rfd::FileDialog::new()
            .set_title("Markdown + JSON + 画像 エクスポート先フォルダを選択");
        if let Some(ref w) = parent_win {
            dlg = dlg.set_parent(w);
        }
        Ok(dlg.pick_folder())
    })
    .await?;

    let Some(dir) = picked else {
        return Ok(None);
    };

    let (vault_dir, gen_name, db_path, gen_key, media_key, dek) = run_blocking(&state, |rt| {
        let dek = rt.crypto.dek().copied();
        let db = rt.db()?;
        Ok((
            db.vault_dir.clone(),
            db.gen_name.clone(),
            db.db_path.clone(),
            db.gen_key.clone(),
            db.media_key.clone(),
            dek,
        ))
    })
    .await?;

    // Stream Markdown + JSON export on a detached read-only WAL connection without blocking UI!
    spawn_io(move || {
        let count = backup::export_markdown_bundle_detached(
            &vault_dir,
            &gen_name,
            &db_path,
            &gen_key,
            &media_key,
            &space_id,
            &dir,
            dek.as_ref(),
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

    // Capture a detached safety snapshot before mutating the space with bulk imports
    let snap_params = run_blocking(&state, |rt| {
        let vmk = rt.crypto.vmk().cloned();
        let db = rt.db()?;
        Ok(vmk.map(|v| {
            (
                db.vault_dir.clone(),
                db.gen_name.clone(),
                db.db_path.clone(),
                db.gen_key.clone(),
                v,
            )
        }))
    })
    .await?;
    if let Some((vdir, gen_name, db_path, gen_key, vmk)) = snap_params {
        let _ = spawn_io(move || {
            backup::create_atomic_snapshot_detached(
                &vdir, &gen_name, &db_path, &gen_key, &vmk, "pre_import",
            )
        })
        .await;
    }

    run_blocking(&state, move |rt| {
        let dek = rt.crypto.dek().copied();
        let db = rt.db_mut()?;
        let report = backup::import_markdown_or_json(db, &space_id, &src, dek.as_ref())?;
        Ok(Some(report))
    })
    .await
}
