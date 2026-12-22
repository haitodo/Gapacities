use aes_gcm::{
    aead::{AeadInPlace, KeyInit},
    Aes256Gcm, Nonce, Tag,
};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chacha20poly1305::{Tag as ChaChaTag, XChaCha20Poly1305, XNonce};
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Cursor, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

use crate::error::{AppError, AppResult};
use crate::vault_crypto::{LockedKey, ProtectionMode, UnwrappedVaultKeys};

pub const ENCRYPTED_PREFIX: &str = "enc:v2:";
pub const LEGACY_ENCRYPTED_PREFIX_V1: &str = "enc:v1:";
pub const BACKUP_MAGIC: &[u8; 8] = b"GCAP0006";
pub const BACKUP_KDF_PROFILE_ARGON2_V1: u8 = 1;
pub const BACKUP_HEADER_LEN: usize = 8 + 1 + 3 + 16 + 12; // 8B magic + 1B profile + 3B flags + 16B salt + 12B seed = 40B
pub const BACKUP_TAG_LEN: usize = 16;
pub const BACKUP_CHUNK_SIZE: usize = 1024 * 1024; // 1 MiB streaming AEAD chunks
const MAX_BACKUP_CHUNK_SIZE: usize = 1024 * 1024;
pub const ARGON2_MEM_KIB: u32 = 65_536;
pub const ARGON2_TIME_COST: u32 = 3;
pub const ARGON2_LANES: u32 = 4;
pub const MAX_MEDIA_BYTES: usize = 32 * 1024 * 1024; // 32 MiB cap for raster image preview
pub const MAX_TEXT_PREVIEW_BYTES: usize = 512 * 1024; // 512 KiB cap for strict UTF-8 text preview
pub const MAX_BLOB_STREAM_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB cap per file blob
const MAX_LOCKOUT_BACKOFF_SECS: u64 = 60;

/// Runtime in-memory cryptographic session. All secret key material is page-locked & zeroized on drop or lock.
pub struct VaultCryptoState {
    pub protection_mode: ProtectionMode,
    pub auto_lock_minutes: u32,
    vmk: Option<LockedKey>,
    dek: Option<LockedKey>,
    normal_att_root: Option<LockedKey>,
    conf_att_root: Option<LockedKey>,
    pub logical_vault_id: [u8; 16],
    pub device_id: String,
    pub session_epoch: Arc<AtomicU64>,
    pub failed_attempts: u32,
    pub lockout_until_epoch: Option<i64>,
    lockout_until_instant: Option<Instant>,
    pub last_activity: Instant,
}

impl Default for VaultCryptoState {
    fn default() -> Self {
        Self {
            protection_mode: ProtectionMode::Dpapi,
            auto_lock_minutes: 15,
            vmk: None,
            dek: None,
            normal_att_root: None,
            conf_att_root: None,
            logical_vault_id: [0u8; 16],
            device_id: String::new(),
            session_epoch: Arc::new(AtomicU64::new(1)),
            failed_attempts: 0,
            lockout_until_epoch: None,
            lockout_until_instant: None,
            last_activity: Instant::now(),
        }
    }
}

impl VaultCryptoState {
    pub fn is_locked(&self) -> bool {
        self.protection_mode.requires_passphrase() && self.vmk.is_none()
    }

    pub fn current_epoch(&self) -> u64 {
        self.session_epoch.load(Ordering::SeqCst)
    }

    pub fn bump_epoch(&self) -> u64 {
        self.session_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    pub fn check_idle_lock(&mut self) -> bool {
        if self.protection_mode.requires_passphrase()
            && self.vmk.is_some()
            && self.auto_lock_minutes > 0
        {
            let idle_limit = Duration::from_secs(u64::from(self.auto_lock_minutes) * 60);
            if self.last_activity.elapsed() >= idle_limit {
                self.lock();
                return true;
            }
        }
        false
    }

    pub fn require_unlocked(&mut self) -> AppResult<()> {
        self.check_idle_lock();
        if self.is_locked() {
            return Err(AppError::VaultLocked);
        }
        self.touch();
        Ok(())
    }

    /// Check unlocked status WITHOUT extending the idle auto-lock timer (used by background workers & polling).
    pub fn require_unlocked_untouched(&mut self) -> AppResult<()> {
        self.check_idle_lock();
        if self.is_locked() {
            return Err(AppError::VaultLocked);
        }
        Ok(())
    }

    pub fn lock(&mut self) {
        self.bump_epoch();
        // Dropping LockedKey overwrites key bytes in memory securely and unlocks RAM pages.
        self.vmk = None;
        self.dek = None;
        self.normal_att_root = None;
        self.conf_att_root = None;
    }

    pub fn set_unlocked_full(&mut self, keys: UnwrappedVaultKeys) {
        self.bump_epoch();
        self.vmk = Some(keys.vmk);
        self.dek = Some(keys.conf_dek);
        self.normal_att_root = Some(keys.normal_att_root);
        self.conf_att_root = Some(keys.conf_att_root);
        self.logical_vault_id = keys.logical_vault_id;
        self.device_id = keys.device_id;
        self.failed_attempts = 0;
        self.lockout_until_epoch = None;
        self.lockout_until_instant = None;
        self.touch();
    }

    /// Unlock ONLY the Normal domain (`vmk` + `normal_att_root`) while keeping `ConfidentialSession`
    /// (`dek` + `conf_att_root`) cryptographically locked (`None`) until explicit step-up auth!
    pub fn set_unlocked_normal_only(
        &mut self,
        vmk: LockedKey,
        normal_att_root: LockedKey,
        logical_vault_id: [u8; 16],
        device_id: String,
    ) {
        self.bump_epoch();
        self.vmk = Some(vmk);
        self.dek = None;
        self.normal_att_root = Some(normal_att_root);
        self.conf_att_root = None;
        self.logical_vault_id = logical_vault_id;
        self.device_id = device_id;
        self.failed_attempts = 0;
        self.lockout_until_epoch = None;
        self.lockout_until_instant = None;
        self.touch();
    }

    /// Step-up unlock of the `ConfidentialSession` (`dek` + `conf_att_root`) without disturbing Normal session.
    pub fn unlock_confidential_session(&mut self, conf_dek: LockedKey, conf_att_root: LockedKey) {
        self.dek = Some(conf_dek);
        self.conf_att_root = Some(conf_att_root);
        self.touch();
    }

    /// Immediately purge `ConfidentialSession` keys (`dek` + `conf_att_root`) from RAM (e.g. on Android backgrounding)
    /// while leaving Normal vault / Normal sync operational.
    pub fn lock_confidential_session(&mut self) {
        self.bump_epoch();
        self.dek = None;
        self.conf_att_root = None;
    }

    pub fn is_confidential_locked(&self) -> bool {
        self.dek.is_none() || self.conf_att_root.is_none()
    }

    pub fn set_unlocked_keys(&mut self, vmk: LockedKey, dek: LockedKey) {
        self.bump_epoch();
        self.vmk = Some(vmk);
        self.dek = Some(dek);
        self.failed_attempts = 0;
        self.lockout_until_epoch = None;
        self.lockout_until_instant = None;
        self.touch();
    }

    pub fn vmk(&self) -> Option<&LockedKey> {
        self.vmk.as_ref()
    }

    pub fn dek(&self) -> Option<&[u8; 32]> {
        self.dek.as_deref()
    }

    pub fn conf_key_clone(&self) -> Option<LockedKey> {
        self.dek.clone()
    }

    pub fn normal_att_root(&self) -> Option<&LockedKey> {
        self.normal_att_root.as_ref()
    }

    pub fn conf_att_root(&self) -> Option<&LockedKey> {
        self.conf_att_root.as_ref()
    }

    /// Initialize persisted lockout state with monotonic clock anchoring to guard against backward NTP/wall-clock jumps.
    pub fn restore_persisted_lockout(&mut self, failed_attempts: u32, lockout_until_epoch: Option<i64>) {
        self.failed_attempts = failed_attempts;
        if let Some(until) = lockout_until_epoch {
            let now = chrono::Utc::now().timestamp();
            let diff = until.saturating_sub(now);
            if diff > 0 {
                let clamped = (diff as u64).min(MAX_LOCKOUT_BACKOFF_SECS);
                self.lockout_until_epoch = Some(now + clamped as i64);
                self.lockout_until_instant = Some(Instant::now() + Duration::from_secs(clamped));
            } else {
                self.lockout_until_epoch = None;
                self.lockout_until_instant = None;
            }
        } else {
            self.lockout_until_epoch = None;
            self.lockout_until_instant = None;
        }
    }

    pub fn check_rate_limit(&self) -> AppResult<()> {
        let Some(until_epoch) = self.lockout_until_epoch else {
            return Ok(());
        };
        // Prefer monotonic in-memory timer when available (immune to backward wall-clock jumps)
        if let Some(until_inst) = self.lockout_until_instant {
            let now_inst = Instant::now();
            if now_inst < until_inst {
                let remaining = until_inst
                    .saturating_duration_since(now_inst)
                    .as_secs()
                    .clamp(1, MAX_LOCKOUT_BACKOFF_SECS);
                return Err(AppError::RateLimited(remaining));
            }
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        if now < until_epoch {
            let diff = (until_epoch - now) as u64;
            if diff <= MAX_LOCKOUT_BACKOFF_SECS {
                return Err(AppError::RateLimited(diff.max(1)));
            }
            // Wall clock jumped backwards beyond maximum possible backoff — do not lock out indefinitely
        }
        Ok(())
    }

    pub fn record_failed_attempt(&mut self) -> (u32, Option<i64>) {
        self.failed_attempts = self.failed_attempts.saturating_add(1);
        let delay_secs: u64 = match self.failed_attempts {
            0..=2 => 0,
            3 => 1,
            4 => 2,
            5 => 4,
            6 => 8,
            7 => 15,
            8 => 30,
            _ => MAX_LOCKOUT_BACKOFF_SECS,
        };
        if delay_secs > 0 {
            self.lockout_until_epoch = Some(chrono::Utc::now().timestamp() + delay_secs as i64);
            self.lockout_until_instant = Some(Instant::now() + Duration::from_secs(delay_secs));
        }
        (self.failed_attempts, self.lockout_until_epoch)
    }
}

fn argon2_with_params(m_kib: u32, t_cost: u32, p_cost: u32) -> AppResult<Argon2<'static>> {
    // Reject absurd/DoS parameters on untrusted headers (cap at 128 MiB, t=6, p=8)
    if !(16_384..=131_072).contains(&m_kib) || !(1..=6).contains(&t_cost) || !(1..=8).contains(&p_cost) {
        return Err(AppError::Integrity(
            "Invalid or unsupported Argon2id parameters in archive header".into(),
        ));
    }
    let params = Params::new(m_kib, t_cost, p_cost, Some(32))
        .map_err(|e| AppError::Crypto(format!("Argon2 params error: {e}")))?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

pub fn derive_key_with_params(
    passphrase: &str,
    salt: &[u8; 16],
    m_kib: u32,
    t_cost: u32,
    p_cost: u32,
) -> AppResult<Zeroizing<[u8; 32]>> {
    let argon2 = argon2_with_params(m_kib, t_cost, p_cost)?;
    let mut key = Zeroizing::new([0u8; 32]);
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, &mut *key)
        .map_err(|e| AppError::Crypto(format!("Key derivation failed: {e}")))?;
    Ok(key)
}

pub fn derive_key_from_passphrase(
    passphrase: &str,
    salt: &[u8; 16],
) -> AppResult<Zeroizing<[u8; 32]>> {
    derive_key_with_params(
        passphrase,
        salt,
        ARGON2_MEM_KIB,
        ARGON2_TIME_COST,
        ARGON2_LANES,
    )
}

/// Unambiguous 32-symbol alphabet (omits 0/O and 1/I to prevent transcription mistakes).
const RECOVERY_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Generate a 160-bit cryptographically random Recovery Key formatted as 8 groups of 4 chars (`XXXX-...-XXXX`).
pub fn generate_recovery_key_string() -> (Zeroizing<[u8; 20]>, Zeroizing<String>) {
    let mut raw = Zeroizing::new([0u8; 20]);
    OsRng.fill_bytes(&mut *raw);
    let mut formatted = Zeroizing::new(String::with_capacity(39));
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut emitted = 0usize;
    for &b in raw.iter() {
        acc = (acc << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let idx = ((acc >> bits) & 0x1f) as usize;
            if emitted > 0 && emitted.is_multiple_of(4) {
                formatted.push('-');
            }
            formatted.push(RECOVERY_ALPHABET[idx] as char);
            emitted += 1;
        }
    }
    (raw, formatted)
}

/// Parse a user-entered Recovery Key (ignoring hyphens/spaces and case) back into its 20 raw bytes.
pub fn decode_recovery_key(input: &str) -> AppResult<Zeroizing<[u8; 20]>> {
    let mut clean: Vec<u8> = Vec::with_capacity(32);
    for ch in input.chars() {
        if ch == '-' || ch.is_whitespace() {
            continue;
        }
        let up = ch.to_ascii_uppercase();
        if !up.is_ascii() {
            return Err(AppError::Validation(
                "リカバリーキーの形式が不正です。".into(),
            ));
        }
        let Some(pos) = RECOVERY_ALPHABET.iter().position(|&b| b == up as u8) else {
            return Err(AppError::Validation(
                "リカバリーキーに無効な文字が含まれています。".into(),
            ));
        };
        clean.push(pos as u8);
    }
    if clean.len() != 32 {
        return Err(AppError::Validation(
            "リカバリーキーは32文字（XXXX-XXXX-...）で入力してください。".into(),
        ));
    }
    let mut out = Zeroizing::new([0u8; 20]);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut out_idx = 0usize;
    for val in clean {
        acc = (acc << 5) | u32::from(val);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out[out_idx] = ((acc >> bits) & 0xff) as u8;
            out_idx += 1;
        }
    }
    Ok(out)
}

pub fn generate_random_key() -> Zeroizing<[u8; 32]> {
    let mut key = Zeroizing::new([0u8; 32]);
    OsRng.fill_bytes(&mut *key);
    key
}

pub fn generate_random_salt() -> [u8; 16] {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    salt
}

pub fn is_encrypted_token(token: &str) -> bool {
    token.starts_with(ENCRYPTED_PREFIX) || token.starts_with(LEGACY_ENCRYPTED_PREFIX_V1)
}

pub fn encrypt_text(key: &[u8; 32], plaintext: &str, aad: &[u8]) -> AppResult<String> {
    encrypt_bytes_to_token(key, plaintext.as_bytes(), aad)
}

pub fn decrypt_text(key: &[u8; 32], token: &str, aad: &[u8]) -> AppResult<String> {
    if !is_encrypted_token(token) {
        return Ok(token.to_string());
    }
    let mut bytes = decrypt_token_to_bytes(key, token, aad)?;
    let raw = std::mem::take(&mut *bytes);
    String::from_utf8(raw).map_err(|_| AppError::Crypto("Decrypted payload is not UTF-8".into()))
}

/// Encrypt bytes into `enc:v2:` token using `BLAKE3` domain-derived subkey + `XChaCha20-Poly1305` (192-bit random nonce).
/// Eliminates the 96-bit random-nonce birthday bound of `enc:v1:` AES-GCM forever.
pub fn encrypt_bytes_to_token(key: &[u8; 32], plaintext: &[u8], aad: &[u8]) -> AppResult<String> {
    let subkey = Zeroizing::new(*blake3::keyed_hash(key, b"gapacities.v3.token.xchacha20").as_bytes());
    let cipher = XChaCha20Poly1305::new_from_slice(&*subkey)
        .map_err(|_| AppError::Crypto("Invalid XChaCha20-Poly1305 key".into()))?;
    let mut nonce_bytes = [0u8; 24];
    OsRng.fill_bytes(&mut nonce_bytes);

    let mut combined = Vec::with_capacity(24 + plaintext.len() + 16);
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(plaintext);
    let tag = cipher
        .encrypt_in_place_detached(XNonce::from_slice(&nonce_bytes), aad, &mut combined[24..])
        .map_err(|_| AppError::Crypto("Encryption failed".into()))?;
    combined.extend_from_slice(&tag);

    let b64_len = combined.len().div_ceil(3) * 4;
    let mut out = String::with_capacity(ENCRYPTED_PREFIX.len() + b64_len);
    out.push_str(ENCRYPTED_PREFIX);
    B64.encode_string(&combined, &mut out);
    Ok(out)
}

fn decrypt_token_inner(
    key: &[u8; 32],
    token: &str,
    aad: &[u8],
    auth_error_on_tag_mismatch: bool,
) -> AppResult<Zeroizing<Vec<u8>>> {
    if let Some(encoded) = token.strip_prefix(ENCRYPTED_PREFIX) {
        let mut combined = B64
            .decode(encoded)
            .map_err(|_| AppError::Crypto("Corrupted ciphertext encoding".into()))?;
        if combined.len() < 24 + 16 {
            return Err(AppError::Crypto("Ciphertext too short".into()));
        }
        let mut nonce_bytes = [0u8; 24];
        nonce_bytes.copy_from_slice(&combined[..24]);
        let tag_start = combined.len() - 16;
        let mut tag_bytes = [0u8; 16];
        tag_bytes.copy_from_slice(&combined[tag_start..]);

        let subkey =
            Zeroizing::new(*blake3::keyed_hash(key, b"gapacities.v3.token.xchacha20").as_bytes());
        let cipher = XChaCha20Poly1305::new_from_slice(&*subkey)
            .map_err(|_| AppError::Crypto("Invalid XChaCha20-Poly1305 key".into()))?;
        cipher
            .decrypt_in_place_detached(
                XNonce::from_slice(&nonce_bytes),
                aad,
                &mut combined[24..tag_start],
                ChaChaTag::from_slice(&tag_bytes),
            )
            .map_err(|_| {
                if auth_error_on_tag_mismatch {
                    AppError::AuthenticationFailed
                } else {
                    AppError::Crypto("Authentication tag verification failed".into())
                }
            })?;
        combined.copy_within(24..tag_start, 0);
        combined.truncate(tag_start - 24);
        return Ok(Zeroizing::new(combined));
    }

    let encoded = token
        .strip_prefix(LEGACY_ENCRYPTED_PREFIX_V1)
        .ok_or_else(|| AppError::Crypto("Missing encrypted prefix".into()))?;
    let mut combined = B64
        .decode(encoded)
        .map_err(|_| AppError::Crypto("Corrupted ciphertext encoding".into()))?;
    if combined.len() < 12 + 16 {
        return Err(AppError::Crypto("Ciphertext too short".into()));
    }
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes.copy_from_slice(&combined[..12]);
    let tag_start = combined.len() - 16;
    let mut tag_bytes = [0u8; 16];
    tag_bytes.copy_from_slice(&combined[tag_start..]);

    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|_| AppError::Crypto("Invalid AES-256-GCM key".into()))?;
    cipher
        .decrypt_in_place_detached(
            Nonce::from_slice(&nonce_bytes),
            aad,
            &mut combined[12..tag_start],
            Tag::from_slice(&tag_bytes),
        )
        .map_err(|_| {
            if auth_error_on_tag_mismatch {
                AppError::AuthenticationFailed
            } else {
                AppError::Crypto("Authentication tag verification failed".into())
            }
        })?;
    combined.copy_within(12..tag_start, 0);
    combined.truncate(tag_start - 12);
    Ok(Zeroizing::new(combined))
}

pub fn decrypt_token_to_bytes(
    key: &[u8; 32],
    token: &str,
    aad: &[u8],
) -> AppResult<Zeroizing<Vec<u8>>> {
    decrypt_token_inner(key, token, aad, false)
}

pub fn decrypt_token_for_passphrase(
    key: &[u8; 32],
    token: &str,
    aad: &[u8],
) -> AppResult<Zeroizing<Vec<u8>>> {
    decrypt_token_inner(key, token, aad, true)
}

fn chunk_nonce(base_nonce: &[u8; 12], chunk_index: u64) -> [u8; 12] {
    let mut n = *base_nonce;
    let tail = u64::from_be_bytes(n[4..12].try_into().unwrap()) ^ chunk_index;
    n[4..12].copy_from_slice(&tail.to_be_bytes());
    n
}

fn chunk_aad(header: &[u8; BACKUP_HEADER_LEN], chunk_index: u64, is_final: u8) -> [u8; BACKUP_HEADER_LEN + 9] {
    let mut aad = [0u8; BACKUP_HEADER_LEN + 9];
    aad[0..BACKUP_HEADER_LEN].copy_from_slice(header);
    aad[BACKUP_HEADER_LEN..BACKUP_HEADER_LEN + 8].copy_from_slice(&chunk_index.to_be_bytes());
    aad[BACKUP_HEADER_LEN + 8] = is_final;
    aad
}

/// Streaming chunked `STREAM` AEAD writer for `.gcap` v6 (`GCAP0006`).
/// Rejects unknown KDF profiles BEFORE running Argon2id; enforces fixed 1 MiB intermediate chunks + exact EOF.
/// Wire format:
///   Header (40B): [8B "GCAP0006"][1B kdf_profile_id][3B flags=0][16B salt][12B base_nonce]
///   Chunk frames: [4B pt_len BE][1B is_final (0|1)][pt_len ciphertext][16B GCM/Poly1305 tag]
pub struct GcapStreamWriter<W: Write> {
    inner: W,
    cipher: Aes256Gcm,
    header: [u8; BACKUP_HEADER_LEN],
    base_nonce: [u8; 12],
    chunk_index: u64,
    buf: Zeroizing<Vec<u8>>,
    bytes_written: u64,
    finished: bool,
}

impl<W: Write> GcapStreamWriter<W> {
    pub fn new(mut inner: W, passphrase: &str) -> AppResult<Self> {
        validate_backup_passphrase_strength(passphrase)?;
        let salt = generate_random_salt();
        let key = derive_key_from_passphrase(passphrase, &salt)?;
        let cipher = Aes256Gcm::new_from_slice(&*key)
            .map_err(|_| AppError::Crypto("Invalid archive cipher key".into()))?;
        let mut base_nonce = [0u8; 12];
        OsRng.fill_bytes(&mut base_nonce);

        let mut header = [0u8; BACKUP_HEADER_LEN];
        header[0..8].copy_from_slice(BACKUP_MAGIC);
        header[8] = BACKUP_KDF_PROFILE_ARGON2_V1;
        header[9..12].copy_from_slice(&[0u8; 3]);
        header[12..28].copy_from_slice(&salt);
        header[28..40].copy_from_slice(&base_nonce);
        inner.write_all(&header)?;

        Ok(Self {
            inner,
            cipher,
            header,
            base_nonce,
            chunk_index: 0,
            buf: Zeroizing::new(Vec::with_capacity(BACKUP_CHUNK_SIZE)),
            bytes_written: BACKUP_HEADER_LEN as u64,
            finished: false,
        })
    }

    fn flush_chunk(&mut self, is_final: bool) -> AppResult<()> {
        let pt_len = self.buf.len();
        if !is_final && pt_len != BACKUP_CHUNK_SIZE {
            return Err(AppError::Crypto(
                "Non-final GCAP0006 chunk must be exactly 1 MiB".into(),
            ));
        }
        let final_flag = if is_final { 1u8 } else { 0u8 };
        let nonce = chunk_nonce(&self.base_nonce, self.chunk_index);
        let aad = chunk_aad(&self.header, self.chunk_index, final_flag);
        let tag = self
            .cipher
            .encrypt_in_place_detached(Nonce::from_slice(&nonce), &aad, &mut self.buf)
            .map_err(|_| AppError::Crypto("Backup chunk encryption failed".into()))?;

        self.inner.write_all(&(pt_len as u32).to_be_bytes())?;
        self.inner.write_all(&[final_flag])?;
        self.inner.write_all(&self.buf)?;
        self.inner.write_all(&tag)?;
        self.bytes_written = self
            .bytes_written
            .saturating_add(4 + 1 + pt_len as u64 + BACKUP_TAG_LEN as u64);
        self.buf.clear();
        self.chunk_index = self.chunk_index.checked_add(1).ok_or_else(|| {
            AppError::Crypto("Backup stream chunk counter overflow".into())
        })?;
        Ok(())
    }

    pub fn write_all_encrypted(&mut self, mut data: &[u8]) -> AppResult<()> {
        if self.finished {
            return Err(AppError::Crypto("Backup stream already finalized".into()));
        }
        while !data.is_empty() {
            let space = BACKUP_CHUNK_SIZE - self.buf.len();
            let take = space.min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() == BACKUP_CHUNK_SIZE {
                self.flush_chunk(false)?;
            }
        }
        Ok(())
    }

    /// Finalize stream by emitting the authenticated final chunk (`is_final = 1`) and flushing the sink.
    pub fn finish(mut self) -> AppResult<(W, u64)> {
        if !self.finished {
            self.flush_chunk(true)?;
            self.finished = true;
            self.inner.flush()?;
        }
        Ok((self.inner, self.bytes_written))
    }
}

impl<W: Write> Write for GcapStreamWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_all_encrypted(buf)
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Streaming chunked AEAD reader for `.gcap` v6 (`GCAP0006`).
/// Validates KDF profile ID BEFORE running Argon2id, enforces fixed 1 MiB non-final chunks, and checks exact EOF.
pub struct GcapStreamReader<R: Read> {
    inner: R,
    cipher: Aes256Gcm,
    header: [u8; BACKUP_HEADER_LEN],
    base_nonce: [u8; 12],
    chunk_index: u64,
    plain_buf: Zeroizing<Vec<u8>>,
    plain_pos: usize,
    saw_final: bool,
}

impl<R: Read> GcapStreamReader<R> {
    pub fn new(mut inner: R, passphrase: &str) -> AppResult<Self> {
        let mut header = [0u8; BACKUP_HEADER_LEN];
        inner.read_exact(&mut header).map_err(|_| {
            AppError::Integrity("Encrypted backup file is truncated".into())
        })?;
        if &header[0..8] != BACKUP_MAGIC {
            return Err(AppError::Integrity(
                "Unrecognized backup file format header (expected GCAP0006)".into(),
            ));
        }
        let profile_id = header[8];
        if header[9..12] != [0u8; 3] || profile_id != BACKUP_KDF_PROFILE_ARGON2_V1 {
            // Reject unknown KDF profiles BEFORE executing expensive Argon2id!
            return Err(AppError::Integrity(
                "Unsupported KDF profile or header flags in GCAP0006 archive".into(),
            ));
        }
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&header[12..28]);
        let mut base_nonce = [0u8; 12];
        base_nonce.copy_from_slice(&header[28..40]);

        let key = derive_key_with_params(
            passphrase,
            &salt,
            ARGON2_MEM_KIB,
            ARGON2_TIME_COST,
            ARGON2_LANES,
        )?;
        let cipher = Aes256Gcm::new_from_slice(&*key)
            .map_err(|_| AppError::Crypto("Invalid archive cipher key".into()))?;

        let mut reader = Self {
            inner,
            cipher,
            header,
            base_nonce,
            chunk_index: 0,
            plain_buf: Zeroizing::new(Vec::new()),
            plain_pos: 0,
            saw_final: false,
        };
        // Authenticate chunk 0 immediately so wrong passphrases fail fast with AuthenticationFailed
        reader.read_next_chunk()?;
        Ok(reader)
    }

    fn read_next_chunk(&mut self) -> AppResult<bool> {
        if self.saw_final {
            return Ok(false);
        }
        let mut frame_hdr = [0u8; 5];
        self.inner.read_exact(&mut frame_hdr).map_err(|_| {
            AppError::Integrity("Encrypted backup stream ended unexpectedly before final chunk".into())
        })?;
        let pt_len = u32::from_be_bytes(frame_hdr[0..4].try_into().unwrap()) as usize;
        let final_flag = frame_hdr[4];
        if pt_len > MAX_BACKUP_CHUNK_SIZE || (final_flag != 0 && final_flag != 1) {
            return Err(AppError::Integrity("Invalid backup chunk frame header".into()));
        }
        if final_flag == 0 && pt_len != BACKUP_CHUNK_SIZE {
            return Err(AppError::Integrity(
                "Non-final GCAP0006 chunk is smaller than 1 MiB (anti-DoS violation)".into(),
            ));
        }

        self.plain_buf.clear();
        self.plain_buf.resize(pt_len, 0);
        if pt_len > 0 {
            self.inner.read_exact(&mut self.plain_buf).map_err(|_| {
                AppError::Integrity("Encrypted backup chunk body is truncated".into())
            })?;
        }
        let mut tag_bytes = [0u8; BACKUP_TAG_LEN];
        self.inner.read_exact(&mut tag_bytes).map_err(|_| {
            AppError::Integrity("Encrypted backup chunk authentication tag is truncated".into())
        })?;

        let nonce = chunk_nonce(&self.base_nonce, self.chunk_index);
        let aad = chunk_aad(&self.header, self.chunk_index, final_flag);
        self.cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&nonce),
                &aad,
                &mut self.plain_buf,
                Tag::from_slice(&tag_bytes),
            )
            .map_err(|_| {
                if self.chunk_index == 0 {
                    AppError::AuthenticationFailed
                } else {
                    AppError::Integrity("Backup chunk authentication failed — archive may be corrupted or tampered".into())
                }
            })?;

        self.plain_pos = 0;
        self.chunk_index = self.chunk_index.checked_add(1).ok_or_else(|| {
            AppError::Integrity("Backup chunk counter overflow".into())
        })?;
        if final_flag == 1 {
            self.saw_final = true;
            // Ensure no unauthenticated trailing bytes were appended after the final chunk
            let mut extra = [0u8; 1];
            if self.inner.read(&mut extra)? != 0 {
                return Err(AppError::Integrity(
                    "Unexpected trailing bytes after final backup chunk".into(),
                ));
            }
        }
        Ok(true)
    }

    pub fn read_exact_decrypted(&mut self, mut dst: &mut [u8]) -> AppResult<()> {
        while !dst.is_empty() {
            if self.plain_pos >= self.plain_buf.len() {
                if !self.read_next_chunk()? {
                    return Err(AppError::Integrity(
                        "Unexpected end of decrypted backup stream".into(),
                    ));
                }
                continue;
            }
            let avail = self.plain_buf.len() - self.plain_pos;
            let take = avail.min(dst.len());
            dst[..take].copy_from_slice(&self.plain_buf[self.plain_pos..self.plain_pos + take]);
            self.plain_pos += take;
            dst = &mut dst[take..];
        }
        Ok(())
    }

    /// Consume any remaining empty final chunk and verify exact authenticated EOF.
    pub fn finish_eof(mut self) -> AppResult<()> {
        while !self.saw_final {
            if self.plain_pos < self.plain_buf.len() {
                return Err(AppError::Integrity(
                    "Unexpected unread payload remaining in backup stream".into(),
                ));
            }
            self.read_next_chunk()?;
        }
        if self.plain_pos < self.plain_buf.len() {
            return Err(AppError::Integrity(
                "Unexpected trailing payload remaining in final backup chunk".into(),
            ));
        }
        Ok(())
    }
}

/// Convenience in-memory wrapper around `GcapStreamWriter`.
pub fn encrypt_backup_archive(plaintext: &[u8], passphrase: &str) -> AppResult<Vec<u8>> {
    let mut writer = GcapStreamWriter::new(Vec::with_capacity(plaintext.len() + 128), passphrase)?;
    writer.write_all_encrypted(plaintext)?;
    let (out, _) = writer.finish()?;
    Ok(out)
}

/// Convenience in-memory wrapper around `GcapStreamReader`.
pub fn decrypt_backup_archive(archive: &[u8], passphrase: &str) -> AppResult<Zeroizing<Vec<u8>>> {
    let mut reader = GcapStreamReader::new(Cursor::new(archive), passphrase)?;
    let mut out = Zeroizing::new(Vec::new());
    loop {
        if reader.plain_pos < reader.plain_buf.len() {
            out.extend_from_slice(&reader.plain_buf[reader.plain_pos..]);
            reader.plain_pos = reader.plain_buf.len();
        }
        if !reader.read_next_chunk()? {
            break;
        }
    }
    Ok(out)
}

pub fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decode fixed-size identifiers without slicing user-provided strings at byte offsets.
pub(crate) fn decode_fixed_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let (pairs, remainder) = text.as_bytes().as_chunks::<2>();
    if pairs.len() != N || !remainder.is_empty() {
        return None;
    }
    let mut bytes = [0; N];
    for (byte, &[hi, lo]) in bytes.iter_mut().zip(pairs) {
        let hi = char::from(hi).to_digit(16)?;
        let lo = char::from(lo).to_digit(16)?;
        *byte = ((hi << 4) | lo) as u8;
    }
    Some(bytes)
}

pub fn sha256_hex(data: &[u8]) -> String {
    bytes_to_hex(&Sha256::digest(data))
}

pub fn sha256_file(path: &Path) -> AppResult<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(bytes_to_hex(&hasher.finalize()))
}

// ---------- Strict Input & Asset Validation ----------

pub fn validate_passphrase_strength(passphrase: &str) -> AppResult<()> {
    if passphrase.chars().count() < 8 {
        return Err(AppError::Validation(
            "パスフレーズは8文字以上で入力してください。".into(),
        ));
    }
    if passphrase.len() > 256 {
        return Err(AppError::Validation(
            "パスフレーズは256バイト以内で入力してください。".into(),
        ));
    }
    Ok(())
}

pub fn validate_backup_passphrase_strength(passphrase: &str) -> AppResult<()> {
    if passphrase.chars().count() < 12 {
        return Err(AppError::Validation(
            "バックアップ用パスフレーズは12文字以上で入力してください。".into(),
        ));
    }
    if passphrase.len() > 256 {
        return Err(AppError::Validation(
            "バックアップ用パスフレーズは256バイト以内で入力してください。".into(),
        ));
    }
    Ok(())
}

pub fn validate_text_len(value: &str, max_chars: usize, field: &str) -> AppResult<()> {
    if value.chars().count() > max_chars {
        return Err(AppError::Validation(format!(
            "{field} exceeds maximum length ({max_chars} chars)"
        )));
    }
    Ok(())
}

pub fn validate_non_empty(value: &str, max_chars: usize, field: &str) -> AppResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(format!("{field} cannot be empty")));
    }
    validate_text_len(trimmed, max_chars, field)?;
    Ok(trimmed.to_string())
}

pub fn validate_layout(layout: &str) -> AppResult<&'static str> {
    match layout {
        "standard" => Ok("standard"),
        "index_card" => Ok("index_card"),
        "profile" => Ok("profile"),
        "encyclopedia" => Ok("encyclopedia"),
        _ => Err(AppError::Validation(format!("Invalid layout: {layout}"))),
    }
}

pub fn validate_block_type(bt: &str) -> AppResult<&'static str> {
    match bt {
        "paragraph" => Ok("paragraph"),
        "heading1" => Ok("heading1"),
        "heading2" => Ok("heading2"),
        "heading3" => Ok("heading3"),
        "heading4" => Ok("heading4"),
        "todo" => Ok("todo"),
        "bullet" => Ok("bullet"),
        "numbered" => Ok("numbered"),
        "toggle" => Ok("toggle"),
        "quote" => Ok("quote"),
        "callout" => Ok("callout"),
        "code" => Ok("code"),
        "table" => Ok("table"),
        "divider" => Ok("divider"),
        "group" => Ok("group"),
        "object_ref" => Ok("object_ref"),
        "image" => Ok("image"),
        "attachment" => Ok("attachment"),
        _ => Err(AppError::Validation(format!("Invalid block type: {bt}"))),
    }
}

pub fn validate_view_mode(vm: &str) -> AppResult<&'static str> {
    match vm {
        "list" => Ok("list"),
        "gallery" => Ok("gallery"),
        "wall" => Ok("wall"),
        "table" => Ok("table"),
        "kanban" => Ok("kanban"),
        _ => Err(AppError::Validation(format!("Invalid view mode: {vm}"))),
    }
}

pub fn validate_date_yyyy_mm_dd(date: &str) -> AppResult<String> {
    let parsed = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| {
        AppError::Validation(format!("Invalid date format (expected YYYY-MM-DD): {date}"))
    })?;
    let normalized = parsed.format("%Y-%m-%d").to_string();
    if normalized != date {
        return Err(AppError::Validation(format!(
            "Date must be canonical zero-padded YYYY-MM-DD: {date}"
        )));
    }
    Ok(normalized)
}

pub fn validate_color(color: &str) -> AppResult<String> {
    let c = color.trim();
    let valid_hex = (c.len() == 7 || c.len() == 4)
        && c.starts_with('#')
        && c[1..].chars().all(|ch| ch.is_ascii_hexdigit());
    if !valid_hex {
        return Err(AppError::Validation(format!("Invalid hex color: {color}")));
    }
    Ok(c.to_string())
}

pub fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn validate_safe_filename(name: &str) -> AppResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 180
        || trimmed == "."
        || trimmed == ".."
        || trimmed.ends_with('.')
        || trimmed.chars().any(|c| {
            c.is_control()
                || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        })
        || is_windows_reserved_name(trimmed)
    {
        return Err(AppError::Validation("Unsafe filename rejected".into()));
    }
    Ok(trimmed.to_string())
}

/// Detect safe raster image MIME type by inspecting magic bytes (prevents polyglot/SVG XSS).
pub fn sniff_safe_image_mime(bytes: &[u8]) -> AppResult<&'static str> {
    if bytes.is_empty() || bytes.len() > MAX_MEDIA_BYTES {
        return Err(AppError::Validation(
            "Image size must be between 1 byte and 25 MiB".into(),
        ));
    }
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Ok("image/png");
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"\xff\xd8\xff" {
        return Ok("image/jpeg");
    }
    if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        return Ok("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    Err(AppError::Validation(
        "Unsupported image format. Only PNG, JPEG, GIF, and WEBP are permitted for security.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_hex_handles_case_length_and_non_ascii_input() {
        assert_eq!(decode_fixed_hex("0FA0"), Some([15, 160]));
        assert_eq!(decode_fixed_hex(&bytes_to_hex(&[1, 255])), Some([1, 255]));
        for invalid in ["123", "12345", "雪a", "aaé", "+0aa", "xyzz"] {
            assert_eq!(decode_fixed_hex::<2>(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn roundtrip_aes_gcm_text() {
        let key = generate_random_key();
        let aad = b"obj-123";
        let secret = "機密メモ: Gapacities Local Security Test";
        let token = encrypt_text(&key, secret, aad).unwrap();
        assert!(token.starts_with(ENCRYPTED_PREFIX));
        assert_ne!(token, secret);
        let plain = decrypt_text(&key, &token, aad).unwrap();
        assert_eq!(plain, secret);
        // Wrong AAD must fail authentication
        assert!(decrypt_text(&key, &token, b"wrong-obj").is_err());
    }

    #[test]
    fn roundtrip_backup_archive() {
        let payload = b"chacha20-encrypted-sqlite-payload";
        assert!(encrypt_backup_archive(payload, "short123").is_err());

        let enc = encrypt_backup_archive(payload, "CorrectHorseBattery99!").unwrap();
        assert_eq!(&enc[0..8], BACKUP_MAGIC);
        let dec = decrypt_backup_archive(&enc, "CorrectHorseBattery99!").unwrap();
        assert_eq!(dec.as_slice(), payload);
        assert!(matches!(
            decrypt_backup_archive(&enc, "WrongPassphrase99!"),
            Err(AppError::AuthenticationFailed)
        ));

        // Legacy/unrecognized headers must be rejected immediately
        let mut bad_header = enc.clone();
        bad_header[0..8].copy_from_slice(b"GCAP0004");
        assert!(matches!(
            decrypt_backup_archive(&bad_header, "CorrectHorseBattery99!"),
            Err(AppError::Integrity(_))
        ));

        // Multi-chunk streaming test (> 1 MiB) + truncation attack rejection
        let multi: Vec<u8> = (0..(BACKUP_CHUNK_SIZE + 12345))
            .map(|i| (i.wrapping_mul(31) & 0xff) as u8)
            .collect();
        let multi_enc = encrypt_backup_archive(&multi, "CorrectHorseBattery99!").unwrap();
        let multi_dec = decrypt_backup_archive(&multi_enc, "CorrectHorseBattery99!").unwrap();
        assert_eq!(multi_dec.as_slice(), multi.as_slice());

        // Appending trailing garbage after final chunk must fail
        let mut trailing = multi_enc.clone();
        trailing.push(0x42);
        assert!(decrypt_backup_archive(&trailing, "CorrectHorseBattery99!").is_err());

        // Truncating after chunk 0 (dropping final chunk) must fail
        let truncated = &multi_enc[..BACKUP_HEADER_LEN + 5 + BACKUP_CHUNK_SIZE + BACKUP_TAG_LEN];
        assert!(decrypt_backup_archive(truncated, "CorrectHorseBattery99!").is_err());
    }

    #[test]
    fn recovery_key_encode_decode_roundtrip() {
        let (raw, formatted) = generate_recovery_key_string();
        assert_eq!(formatted.len(), 39); // 32 chars + 7 hyphens
        let parsed = decode_recovery_key(&formatted).unwrap();
        assert_eq!(*parsed, *raw);
        // Case-insensitive and whitespace/hyphen tolerant
        let messy = format!("  {}  ", formatted.to_lowercase().replace('-', " "));
        assert_eq!(*decode_recovery_key(&messy).unwrap(), *raw);
        // Invalid chars or length rejected
        assert!(decode_recovery_key("0000-1111-OOOO-IIII").is_err());
    }

    #[test]
    fn validate_view_mode_supports_kanban() {
        assert_eq!(validate_view_mode("kanban").unwrap(), "kanban");
        assert_eq!(validate_view_mode("gallery").unwrap(), "gallery");
        assert!(validate_view_mode("invalid_mode").is_err());
    }

    #[test]
    fn mime_sniffing_rejects_svg_and_scripts() {
        assert_eq!(sniff_safe_image_mime(b"\x89PNG\r\n\x1a\n1234").unwrap(), "image/png");
        assert!(sniff_safe_image_mime(b"<svg onload=alert(1)></svg>").is_err());
    }
}
