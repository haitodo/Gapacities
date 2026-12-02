use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::ops::Deref;
use std::path::{Component, Path, PathBuf};
#[cfg(windows)]
use std::path::Prefix;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rusqlite::{
    backup::{Backup, StepResult},
    config::DbConfig,
    limits::Limit,
    Connection, OpenFlags,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use zeroize::{Zeroize, Zeroizing};

use crate::error::{AppError, AppResult};
use crate::security;

pub const VAULT_V2_DIR_NAME: &str = "vault-v2";
pub const ENVELOPE_FILE: &str = "vault.key.json";
pub const CURRENT_POINTER_FILE: &str = "CURRENT";
pub const VAULTS_DIR_NAME: &str = "vaults";
pub const GEN_DB_FILE: &str = "vault.db";
pub const GEN_KEY_FILE: &str = "key.gkey";
pub const GEN_SUBKEYS_FILE: &str = "subkeys.gkey";
pub const GEN_SHA_FILE: &str = "vault.db.sha256";
pub const GEN_RETAINED_BLOBS_FILE: &str = "retained_blobs.gbin";
pub const DPAPI_ENTROPY: &[u8] = b"Gapacities.VaultKey.v5";

unsafe extern "C" {
    fn sqlite3_key(db: *mut rusqlite::ffi::sqlite3, key: *const c_void, len: i32) -> i32;
}

/// 256-bit cryptographic key stored on its own dedicated OS page:
/// - Windows: `VirtualAlloc` + `VirtualLock` + `Zeroize`
/// - Android / Linux / Unix: `sysconf(_SC_PAGESIZE)` (4 KiB or 16 KiB) + `mmap` + `mlock` + `madvise(MADV_DONTDUMP)` + `Zeroize`
pub struct LockedKey {
    ptr: NonNull<[u8; 32]>,
    page_bytes: usize,
    page_allocated: bool,
    locked: bool,
}

unsafe impl Send for LockedKey {}
unsafe impl Sync for LockedKey {}

/// Disable core dumps / ptrace attachment in release builds on Android & Linux.
pub fn harden_process_memory() {
    #[cfg(all(any(target_os = "android", target_os = "linux"), not(debug_assertions)))]
    unsafe {
        let _ = libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
}

impl LockedKey {
    #[cfg(target_os = "windows")]
    fn alloc_slot() -> (NonNull<[u8; 32]>, usize, bool, bool) {
        use windows_sys::Win32::System::Memory::{
            VirtualAlloc, VirtualLock, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE,
        };
        const PAGE_BYTES: usize = 4096;
        let raw_ptr = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                PAGE_BYTES,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        if let Some(nn) = NonNull::new(raw_ptr.cast::<[u8; 32]>()) {
            let locked = unsafe { VirtualLock(raw_ptr, PAGE_BYTES) != 0 };
            (nn, PAGE_BYTES, true, locked)
        } else {
            let boxed = Box::into_raw(Box::new([0u8; 32]));
            let nn = NonNull::new(boxed).expect("Box::into_raw is non-null");
            (nn, 32, false, false)
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn alloc_slot() -> (NonNull<[u8; 32]>, usize, bool, bool) {
        let raw_ps = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        // Supports both 4 KiB and Android 15+ mandatory 16 KiB page sizes dynamically
        let page_bytes = if raw_ps >= 4096 { raw_ps as usize } else { 16_384 };
        let raw_ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page_bytes,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if raw_ptr != libc::MAP_FAILED && !raw_ptr.is_null() {
            #[cfg(any(target_os = "android", target_os = "linux"))]
            unsafe {
                let _ = libc::madvise(raw_ptr, page_bytes, libc::MADV_DONTDUMP);
            }
            let locked = unsafe { libc::mlock(raw_ptr, page_bytes) == 0 };
            if let Some(nn) = NonNull::new(raw_ptr.cast::<[u8; 32]>()) {
                return (nn, page_bytes, true, locked);
            }
        }
        let boxed = Box::into_raw(Box::new([0u8; 32]));
        let nn = NonNull::new(boxed).expect("Box::into_raw is non-null");
        (nn, 32, false, false)
    }

    pub fn new(mut raw: [u8; 32]) -> Self {
        let key = Self::from_slice_unchecked(&raw);
        raw.zeroize();
        key
    }

    fn from_slice_unchecked(src: &[u8; 32]) -> Self {
        let (ptr, page_bytes, page_allocated, locked) = Self::alloc_slot();
        unsafe {
            ptr.as_ptr().write(*src);
        }
        Self {
            ptr,
            page_bytes,
            page_allocated,
            locked,
        }
    }

    pub fn random() -> Self {
        let key = security::generate_random_key();
        Self::from_slice_unchecked(&key)
    }

    pub fn from_slice(slice: &[u8]) -> AppResult<Self> {
        if slice.len() != 32 {
            return Err(AppError::Crypto("Invalid 256-bit key length".into()));
        }
        let (ptr, page_bytes, page_allocated, locked) = Self::alloc_slot();
        unsafe {
            std::ptr::copy_nonoverlapping(slice.as_ptr(), ptr.as_ptr().cast::<u8>(), 32);
        }
        Ok(Self {
            ptr,
            page_bytes,
            page_allocated,
            locked,
        })
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        unsafe { self.ptr.as_ref() }
    }

    pub fn is_page_locked(&self) -> bool {
        self.locked
    }
}

impl Clone for LockedKey {
    fn clone(&self) -> Self {
        Self::from_slice_unchecked(self.as_bytes())
    }
}

impl Deref for LockedKey {
    type Target = [u8; 32];
    fn deref(&self) -> &Self::Target {
        self.as_bytes()
    }
}

impl Drop for LockedKey {
    fn drop(&mut self) {
        unsafe {
            self.ptr.as_mut().zeroize();
            #[cfg(target_os = "windows")]
            {
                use windows_sys::Win32::System::Memory::{VirtualFree, VirtualUnlock, MEM_RELEASE};
                if self.locked {
                    VirtualUnlock(self.ptr.as_ptr().cast(), self.page_bytes);
                }
                if self.page_allocated {
                    VirtualFree(self.ptr.as_ptr().cast(), 0, MEM_RELEASE);
                } else {
                    drop(Box::from_raw(self.ptr.as_ptr()));
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                if self.locked {
                    let _ = libc::munlock(self.ptr.as_ptr().cast(), self.page_bytes);
                }
                if self.page_allocated {
                    let _ = libc::munmap(self.ptr.as_ptr().cast(), self.page_bytes);
                } else {
                    drop(Box::from_raw(self.ptr.as_ptr()));
                }
            }
        }
    }
}

/// Incremental RFC 2104 HMAC-SHA256 state for single-pass streaming file ingestion (zeroizes pads on drop).
pub struct HmacSha256Streamer {
    inner: Sha256,
    opad: Zeroizing<[u8; 64]>,
}

impl HmacSha256Streamer {
    pub fn new(key: &[u8]) -> Self {
        const BLOCK: usize = 64;
        let mut k_block = Zeroizing::new([0u8; BLOCK]);
        if key.len() > BLOCK {
            let digest = Sha256::digest(key);
            k_block[..32].copy_from_slice(&digest);
        } else {
            k_block[..key.len()].copy_from_slice(key);
        }
        let mut ipad = Zeroizing::new([0x36u8; BLOCK]);
        let mut opad = Zeroizing::new([0x5cu8; BLOCK]);
        for i in 0..BLOCK {
            ipad[i] ^= k_block[i];
            opad[i] ^= k_block[i];
        }
        let mut inner = Sha256::new();
        inner.update(*ipad);
        Self { inner, opad }
    }

    pub fn update(&mut self, chunk: &[u8]) {
        self.inner.update(chunk);
    }

    pub fn finalize(self) -> [u8; 32] {
        let inner_hash = self.inner.finalize();
        let mut outer = Sha256::new();
        outer.update(*self.opad);
        outer.update(inner_hash);
        let out = outer.finalize();
        let mut res = [0u8; 32];
        res.copy_from_slice(&out);
        res
    }
}

/// RFC 5869 HMAC-SHA256 helper (no extra crate dependency).
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut st = HmacSha256Streamer::new(key);
    st.update(data);
    st.finalize()
}

/// RFC 5869 HKDF-SHA256 producing 32 bytes (used to combine Argon2id + DPAPI in 2-Factor mode).
pub fn hkdf_sha256_32(salt: &[u8], ikm: &[u8], info: &[u8]) -> Zeroizing<[u8; 32]> {
    let effective_salt: &[u8] = if salt.is_empty() { &[0u8; 32] } else { salt };
    let prk = Zeroizing::new(hmac_sha256(effective_salt, ikm));
    let mut t1_input = Vec::with_capacity(info.len() + 1);
    t1_input.extend_from_slice(info);
    t1_input.push(1u8);
    Zeroizing::new(hmac_sha256(&*prk, &t1_input))
}

/// Combine Argon2id KEK (32B) and DPAPI device secret (32B) via HKDF-SHA256 for 2-Factor protection.
pub fn derive_two_factor_kek(
    argon2_kek: &[u8; 32],
    device_secret: &[u8; 32],
    salt: &[u8; 16],
) -> Zeroizing<[u8; 32]> {
    let mut ikm = Zeroizing::new([0u8; 64]);
    ikm[..32].copy_from_slice(argon2_kek);
    ikm[32..].copy_from_slice(device_secret);
    hkdf_sha256_32(salt, &*ikm, b"gapacities:2fa-kek:v3")
}

/// Windows DPAPI encryption/decryption bound to CURRENT_USER + Gapacities app-specific entropy.
#[cfg(target_os = "windows")]
pub fn dpapi_protect(bytes: &[u8]) -> AppResult<Vec<u8>> {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    if bytes.is_empty() || bytes.len() > 8192 {
        return Err(AppError::Crypto("Invalid DPAPI input length".into()));
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptProtectData(
            &input,
            ptr::null(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(AppError::Crypto(format!(
            "Windows DPAPI 保護に失敗しました: {}",
            std::io::Error::last_os_error()
        )));
    }
    if out.pbData.is_null() || out.cbData == 0 {
        if !out.pbData.is_null() {
            unsafe {
                LocalFree(out.pbData.cast());
            }
        }
        return Err(AppError::Crypto("Windows DPAPI returned empty output".into()));
    }
    unsafe {
        let slice = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let vec = slice.to_vec();
        slice.zeroize();
        LocalFree(out.pbData.cast());
        Ok(vec)
    }
}

#[cfg(target_os = "windows")]
pub fn dpapi_unprotect(bytes: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
    use std::ptr;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    if bytes.is_empty() || bytes.len() > 16384 {
        return Err(AppError::Crypto("Invalid DPAPI protected blob length".into()));
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            ptr::null_mut(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(AppError::Crypto(format!(
            "Windows DPAPI 復号に失敗しました（別ユーザーまたは破損キー）: {}",
            std::io::Error::last_os_error()
        )));
    }
    if out.pbData.is_null() || out.cbData == 0 {
        if !out.pbData.is_null() {
            unsafe {
                LocalFree(out.pbData.cast());
            }
        }
        return Err(AppError::Crypto(
            "Windows DPAPI 復号結果が空でした（破損キー）".into(),
        ));
    }
    unsafe {
        let slice = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = Zeroizing::new(slice.to_vec());
        slice.zeroize();
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}

#[cfg(not(target_os = "windows"))]
pub fn dpapi_protect(_bytes: &[u8]) -> AppResult<Vec<u8>> {
    Err(AppError::Crypto("Windows DPAPI is only available on Windows".into()))
}

#[cfg(not(target_os = "windows"))]
pub fn dpapi_unprotect(_bytes: &[u8]) -> AppResult<Zeroizing<Vec<u8>>> {
    Err(AppError::Crypto("Windows DPAPI is only available on Windows".into()))
}

/// Reject UNC/network share paths on Windows to prevent SQLite lock corruption and NTLM credential leaks.
#[cfg(target_os = "windows")]
pub fn validate_local_disk_path(path: &Path) -> AppResult<()> {
    let drive = match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(c) | Prefix::VerbatimDisk(c) if path.is_absolute() => c,
            _ => {
                return Err(AppError::Validation(
                    "安全のためネットワーク共有（UNCパス）は許可されていません。ローカルドライブを選択してください。".into(),
                ))
            }
        },
        _ => {
            return Err(AppError::Validation(
                "ローカルドライブの絶対パスが必要です。".into(),
            ))
        }
    };
    let root = [u16::from(drive), b':' as u16, b'\\' as u16, 0u16];
    let drive_type =
        unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
    // 2 = DRIVE_REMOVABLE, 3 = DRIVE_FIXED, 6 = DRIVE_RAMDISK
    if !matches!(drive_type, 2 | 3 | 6) {
        return Err(AppError::Validation(
            "ローカルディスクまたはリムーバブルディスクを選択してください（ネットワークドライブ不可）。".into(),
        ));
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn validate_local_disk_path(_path: &Path) -> AppResult<()> {
    Ok(())
}

/// Resolve the deepest existing ancestor via `canonicalize`, re-append remaining components,
/// strip Windows `\\?\` verbatim prefixes, and normalize case on Windows for reliable containment checks.
fn normalize_path_for_containment(path: &Path) -> String {
    let mut existing = path.to_path_buf();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
    }
    let mut resolved = fs::canonicalize(&existing).unwrap_or(existing);
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    let mut normalized = PathBuf::new();
    for comp in resolved.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let s = normalized.to_string_lossy();
    #[cfg(target_os = "windows")]
    {
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        stripped
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        s.trim_end_matches('/').to_string()
    }
}

/// Reject destination paths that reside inside the vault internal directory.
pub fn reject_path_inside_vault(target: &Path, vault_dir: &Path) -> AppResult<()> {
    let vault_norm = normalize_path_for_containment(vault_dir);
    let target_norm = normalize_path_for_containment(target);
    let sep = if cfg!(target_os = "windows") { '\\' } else { '/' };
    let is_inside = target_norm == vault_norm
        || (target_norm.starts_with(&vault_norm)
            && target_norm.as_bytes().get(vault_norm.len()) == Some(&(sep as u8)));
    if is_inside {
        return Err(AppError::Validation(
            "安全のためボールト内部フォルダ配下は保存先に指定できません。別のフォルダを選択してください。".into(),
        ));
    }
    Ok(())
}

fn is_transient_win_lock(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5) | Some(32) | Some(33))
        || err.kind() == std::io::ErrorKind::PermissionDenied
}

pub fn atomic_write_file(path: &Path, bytes: &[u8]) -> AppResult<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;

    const DELAYS_MS: [u64; 5] = [10, 20, 40, 60, 100];
    let mut current = tmp;
    for (attempt, delay) in DELAYS_MS.iter().enumerate() {
        match current.persist(path) {
            Ok(_) => {
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = crate::win_fs::fsync_parent_dir(path);
                }
                return Ok(());
            }
            Err(pe) => {
                if attempt + 1 < DELAYS_MS.len() && is_transient_win_lock(&pe.error) {
                    current = pe.file;
                    std::thread::sleep(Duration::from_millis(*delay));
                    continue;
                }
                return Err(AppError::Io(format!(
                    "Atomic file persist failed: {}",
                    pe.error
                )));
            }
        }
    }
    Ok(())
}

pub fn rename_dir_with_retry(from: &Path, to: &Path) -> AppResult<()> {
    const DELAYS_MS: [u64; 5] = [15, 30, 60, 100, 150];
    for (attempt, delay) in DELAYS_MS.iter().enumerate() {
        match fs::rename(from, to) {
            Ok(()) => {
                #[cfg(not(target_os = "windows"))]
                {
                    let _ = crate::win_fs::fsync_parent_dir(to);
                }
                return Ok(());
            }
            Err(err) => {
                if attempt + 1 < DELAYS_MS.len() && is_transient_win_lock(&err) {
                    std::thread::sleep(Duration::from_millis(*delay));
                    continue;
                }
                return Err(err.into());
            }
        }
    }
    Ok(())
}

/// Sweep orphaned `.tmp*` staging directories left behind by abrupt crashes or aborts.
pub fn cleanup_orphaned_staging_dirs(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(".tmp") {
            let path = entry.path();
            if path.is_dir() {
                let _ = fs::remove_dir_all(&path);
            } else if path.is_file() {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

/// Open an encrypted SQLite3 Multiple Ciphers (ChaCha20-Poly1305) database using a direct 256-bit
/// raw binary key (`raw:bin:` bypasses redundant 64,007-iteration PBKDF2 on already-random 256-bit keys).
pub fn open_encrypted_connection_with_cache(
    path: &Path,
    key: &[u8],
    read_only: bool,
    cache_kib: i32,
) -> AppResult<Connection> {
    if key.len() != 32 {
        return Err(AppError::Crypto("Invalid 256-bit SQLite encryption key length".into()));
    }
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    };
    let conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, 70 * 1024 * 1024)?;
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    conn.execute_batch("PRAGMA cipher = 'chacha20';")?;

    // Prefix with `raw:bin:` so SQLite3MC uses our CSPRNG 256-bit key directly without PBKDF2 overhead.
    let mut raw_key = Zeroizing::new([0u8; 40]);
    raw_key[..8].copy_from_slice(b"raw:bin:");
    raw_key[8..40].copy_from_slice(key);
    let rc = unsafe { sqlite3_key(conn.handle(), raw_key.as_ptr().cast(), raw_key.len() as i32) };
    if rc != rusqlite::ffi::SQLITE_OK {
        return Err(AppError::Crypto(
            "SQLite3MC ChaCha20-Poly1305 の暗号鍵初期化に失敗しました。".into(),
        ));
    }
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.execute_batch(&format!(
        "
        PRAGMA trusted_schema = OFF;
        PRAGMA foreign_keys = ON;
        PRAGMA temp_store = MEMORY;
        PRAGMA secure_delete = ON;
        PRAGMA cache_size = -{cache_kib};
        PRAGMA synchronous = FULL;
        "
    ))?;
    Ok(conn)
}

/// Open an encrypted connection with a lean 4 MiB page cache (for short-lived verify/backup/read connections).
pub fn open_encrypted_connection(
    path: &Path,
    key: &[u8],
    read_only: bool,
) -> AppResult<Connection> {
    open_encrypted_connection_with_cache(path, key, read_only, 4_000)
}

pub fn open_live_encrypted_connection(path: &Path, key: &[u8]) -> AppResult<Connection> {
    let conn = open_encrypted_connection_with_cache(path, key, false, 64_000)?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA wal_autocheckpoint = 512;
        ",
    )?;
    Ok(conn)
}

/// Verify an encrypted SQLite connection's structural integrity and foreign keys.
pub fn verify_sqlite_integrity(conn: &Connection) -> AppResult<()> {
    let ok: String = conn.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    if !ok.eq_ignore_ascii_case("ok") {
        return Err(AppError::Integrity(format!(
            "Database integrity check failed: {ok}"
        )));
    }
    let mut fk_stmt = conn.prepare("PRAGMA foreign_key_check")?;
    if fk_stmt.exists([])? {
        return Err(AppError::Integrity(
            "Database foreign key check detected violations".into(),
        ));
    }
    Ok(())
}

/// Atomically copy an encrypted SQLite connection into a brand-new self-contained
/// ChaCha20-Poly1305 encrypted single-file database (with fresh key), optionally verify integrity, and fsync.
/// - `exclusive = true`: completes in a single `step(-1)` shot with zero timer-granularity sleeps.
/// - `exclusive = false`: steps 1024 pages (4 MiB) per chunk with bounded backoff and a 45s deadline.
pub fn copy_to_encrypted_file_ex(
    from: &Connection,
    dest_path: &Path,
    dest_key: &[u8],
    exclusive: bool,
    verify: bool,
) -> AppResult<()> {
    {
        let mut to = open_encrypted_connection_with_cache(dest_path, dest_key, false, 8_000)?;
        to.execute_batch("PRAGMA journal_mode = DELETE; PRAGMA synchronous = OFF;")?;
        {
            let backup = Backup::new(from, &mut to)?;
            if exclusive {
                backup.step(-1)?;
            } else {
                let deadline = Instant::now() + Duration::from_secs(45);
                let mut busy_streak: u32 = 0;
                loop {
                    match backup.step(1024)? {
                        StepResult::Done => break,
                        StepResult::More => {
                            busy_streak = 0;
                            std::thread::yield_now();
                        }
                        StepResult::Busy | StepResult::Locked => {
                            if Instant::now() >= deadline {
                                return Err(AppError::Conflict(
                                    "Online encrypted backup timed out due to continuous write contention".into(),
                                ));
                            }
                            busy_streak = busy_streak.saturating_add(1);
                            let backoff_ms = (5u64 << busy_streak.min(4)).min(80);
                            std::thread::sleep(Duration::from_millis(backoff_ms));
                        }
                        _ => {
                            if Instant::now() >= deadline {
                                return Err(AppError::Io("Online encrypted backup timed out".into()));
                            }
                            std::thread::yield_now();
                        }
                    }
                }
            }
        }
        to.execute_batch("PRAGMA synchronous = FULL; PRAGMA journal_mode = DELETE;")?;
    }
    if verify {
        let reopened = open_encrypted_connection(dest_path, dest_key, true)?;
        verify_sqlite_integrity(&reopened)?;
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(dest_path)?
        .sync_all()?;
    Ok(())
}

pub fn copy_to_encrypted_file(
    from: &Connection,
    dest_path: &Path,
    dest_key: &[u8],
) -> AppResult<()> {
    copy_to_encrypted_file_ex(from, dest_path, dest_key, true, true)
}

// ---------- Key Protection Modes & External Envelope (`vault.key.json`) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectionMode {
    Dpapi,
    Passphrase,
    TwoFactor,
    /// Android StrongBox/TEE (`BIOMETRIC_STRONG | DEVICE_CREDENTIAL`) or Windows TPM hardware secret wrap.
    HardwareKeystore,
    /// True Hardware 2-Factor (`StrongBox AES-256-GCM × Argon2id` or `TPM 2.0 × Argon2id`).
    HardwareTwoFactor,
}

impl ProtectionMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProtectionMode::Dpapi => "dpapi",
            ProtectionMode::Passphrase => "passphrase",
            ProtectionMode::TwoFactor => "two_factor",
            ProtectionMode::HardwareKeystore => "hardware_keystore",
            ProtectionMode::HardwareTwoFactor => "hardware_two_factor",
        }
    }

    pub fn from_str_opt(s: Option<&str>) -> AppResult<Self> {
        match s.unwrap_or("passphrase") {
            "dpapi" => Ok(ProtectionMode::Dpapi),
            "passphrase" => Ok(ProtectionMode::Passphrase),
            "two_factor" => Ok(ProtectionMode::TwoFactor),
            "hardware_keystore" => Ok(ProtectionMode::HardwareKeystore),
            "hardware_two_factor" => Ok(ProtectionMode::HardwareTwoFactor),
            other => Err(AppError::Validation(format!(
                "Invalid protection mode: {other}"
            ))),
        }
    }

    pub fn requires_passphrase(&self) -> bool {
        matches!(
            self,
            ProtectionMode::Passphrase
                | ProtectionMode::TwoFactor
                | ProtectionMode::HardwareTwoFactor
        )
    }
}

pub const ENVELOPE_VERSION: u32 = 5;

pub fn generate_hex_id_128() -> ([u8; 16], String) {
    let mut raw = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut raw);
    let hex = security::bytes_to_hex(&raw);
    (raw, hex)
}

pub fn parse_hex_id_128(hex: &str) -> AppResult<[u8; 16]> {
    if hex.len() != 32 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(AppError::Validation("Invalid 128-bit hex identifier".into()));
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
            .map_err(|_| AppError::Validation("Invalid hex byte".into()))?;
    }
    Ok(out)
}

#[derive(Clone)]
pub struct UnwrappedVaultKeys {
    pub vmk: LockedKey,
    pub conf_dek: LockedKey,
    pub normal_att_root: LockedKey,
    pub conf_att_root: LockedKey,
    pub logical_vault_id: [u8; 16],
    pub device_id: String,
}

#[derive(Clone)]
pub struct GenerationSubkeys {
    pub logical_vault_id: [u8; 16],
    pub conf_dek: LockedKey,
    pub normal_att_root: LockedKey,
    pub conf_att_root: LockedKey,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct KdfParams {
    pub m_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    pub fn default_argon2id() -> Self {
        Self {
            m_kib: security::ARGON2_MEM_KIB,
            t_cost: security::ARGON2_TIME_COST,
            p_cost: security::ARGON2_LANES,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultKeyEnvelope {
    pub version: u32,
    pub cipher: String,
    pub logical_vault_id: String,
    #[serde(default)]
    pub attachment_vault_id: Option<String>,
    pub device_id: String,
    pub protection_mode: ProtectionMode,
    pub auto_lock_minutes: u32,
    pub failed_attempts: u32,
    pub lockout_until_epoch: Option<i64>,
    pub kdf_salt_b64: Option<String>,
    #[serde(default)]
    pub kdf_params: Option<KdfParams>,
    pub wrapped_vmk_dpapi_b64: Option<String>,
    pub wrapped_vmk_aead: Option<String>,
    pub wrapped_device_secret_dpapi_b64: Option<String>,
    #[serde(default)]
    pub wrapped_vmk_recovery_aead: Option<String>,
    pub wrapped_conf_dek_by_vmk: String,
    pub wrapped_normal_att_root_by_vmk: String,
    pub wrapped_conf_att_root_by_conf: String,
    pub updated_at: String,
}

impl VaultKeyEnvelope {
    pub fn path_in(vault_dir: &Path) -> std::path::PathBuf {
        vault_dir.join(ENVELOPE_FILE)
    }

    pub fn has_recovery_key(&self) -> bool {
        self.wrapped_vmk_recovery_aead
            .as_deref()
            .is_some_and(|s| !s.is_empty())
    }

    pub fn effective_attachment_vault_id(&self) -> &str {
        self.attachment_vault_id
            .as_deref()
            .unwrap_or(&self.logical_vault_id)
    }

    pub fn logical_vault_id_bytes(&self) -> AppResult<[u8; 16]> {
        parse_hex_id_128(self.effective_attachment_vault_id())
    }

    pub fn load(vault_dir: &Path) -> AppResult<Option<Self>> {
        let p = Self::path_in(vault_dir);
        if !p.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&p)?;
        let env: Self = serde_json::from_str(&raw)
            .map_err(|e| AppError::Integrity(format!("Corrupted vault key envelope: {e}")))?;
        if env.version != ENVELOPE_VERSION {
            return Err(AppError::Integrity(format!(
                "Unsupported vault key envelope version: {} (expected v{})",
                env.version, ENVELOPE_VERSION
            )));
        }
        let _ = parse_hex_id_128(&env.logical_vault_id)?;
        if let Some(ref av) = env.attachment_vault_id {
            let _ = parse_hex_id_128(av)?;
        }
        let _ = parse_hex_id_128(&env.device_id)?;
        Ok(Some(env))
    }

    pub fn save(&self, vault_dir: &Path) -> AppResult<()> {
        let bytes = serde_json::to_vec_pretty(self)?;
        atomic_write_file(&Self::path_in(vault_dir), &bytes)
    }

    fn wrap_att_roots(
        logical_vault_id: &str,
        vmk: &LockedKey,
        conf_dek: &LockedKey,
        normal_att_root: &LockedKey,
        conf_att_root: &LockedKey,
    ) -> AppResult<(String, String)> {
        let norm_aad = format!("gapacities:normal_att_root:v5:{logical_vault_id}");
        let conf_aad = format!("gapacities:conf_att_root:v5:{logical_vault_id}");
        let w_norm = security::encrypt_bytes_to_token(
            vmk.as_bytes(),
            normal_att_root.as_bytes(),
            norm_aad.as_bytes(),
        )?;
        let w_conf = security::encrypt_bytes_to_token(
            conf_dek.as_bytes(),
            conf_att_root.as_bytes(),
            conf_aad.as_bytes(),
        )?;
        Ok((w_norm, w_conf))
    }

    fn unwrap_subkeys(&self, vmk: LockedKey) -> AppResult<UnwrappedVaultKeys> {
        let att_vid_str = self.effective_attachment_vault_id();
        let logical_vault_id = parse_hex_id_128(att_vid_str)?;
        let conf_aad = format!("gapacities:conf_dek:v5:{att_vid_str}");
        let conf_raw = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &self.wrapped_conf_dek_by_vmk,
            conf_aad.as_bytes(),
        )?;
        let conf_dek = LockedKey::from_slice(&conf_raw)?;

        let norm_aad = format!("gapacities:normal_att_root:v5:{att_vid_str}");
        let norm_raw = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &self.wrapped_normal_att_root_by_vmk,
            norm_aad.as_bytes(),
        )?;
        let normal_att_root = LockedKey::from_slice(&norm_raw)?;

        let catt_aad = format!("gapacities:conf_att_root:v5:{att_vid_str}");
        let catt_raw = security::decrypt_token_to_bytes(
            conf_dek.as_bytes(),
            &self.wrapped_conf_att_root_by_conf,
            catt_aad.as_bytes(),
        )?;
        let conf_att_root = LockedKey::from_slice(&catt_raw)?;

        Ok(UnwrappedVaultKeys {
            vmk,
            conf_dek,
            normal_att_root,
            conf_att_root,
            logical_vault_id,
            device_id: self.device_id.clone(),
        })
    }

    pub fn new_dpapi_full(
        logical_vault_id_hex: String,
        device_id_hex: String,
        vmk: &LockedKey,
        conf_dek: &LockedKey,
        normal_att_root: &LockedKey,
        conf_att_root: &LockedKey,
        auto_lock_minutes: u32,
    ) -> AppResult<Self> {
        let _ = parse_hex_id_128(&logical_vault_id_hex)?;
        let _ = parse_hex_id_128(&device_id_hex)?;
        let dpapi_blob = dpapi_protect(vmk.as_bytes())?;
        let conf_aad = format!("gapacities:conf_dek:v5:{logical_vault_id_hex}");
        let wrapped_conf = security::encrypt_bytes_to_token(
            vmk.as_bytes(),
            conf_dek.as_bytes(),
            conf_aad.as_bytes(),
        )?;
        let (w_norm, w_catt) = Self::wrap_att_roots(
            &logical_vault_id_hex,
            vmk,
            conf_dek,
            normal_att_root,
            conf_att_root,
        )?;
        Ok(Self {
            version: ENVELOPE_VERSION,
            cipher: "chacha20-poly1305".into(),
            logical_vault_id: logical_vault_id_hex,
            attachment_vault_id: None,
            device_id: device_id_hex,
            protection_mode: ProtectionMode::Dpapi,
            auto_lock_minutes: auto_lock_minutes.min(240),
            failed_attempts: 0,
            lockout_until_epoch: None,
            kdf_salt_b64: None,
            kdf_params: None,
            wrapped_vmk_dpapi_b64: Some(B64.encode(dpapi_blob)),
            wrapped_vmk_aead: None,
            wrapped_device_secret_dpapi_b64: None,
            wrapped_vmk_recovery_aead: None,
            wrapped_conf_dek_by_vmk: wrapped_conf,
            wrapped_normal_att_root_by_vmk: w_norm,
            wrapped_conf_att_root_by_conf: w_catt,
            updated_at: crate::db::now_iso(),
        })
    }

    /// Re-wrap imported `.gcap` v6 or snapshot subkeys (`logical_vault_id`, `conf_dek`, `normal_att_root`, `conf_att_root`)
    /// under `vmk` WITHOUT invalidating `wrapped_vmk_aead` (Passphrase/2FA) or `wrapped_vmk_recovery_aead`.
    pub fn with_imported_subkeys(
        &self,
        vmk: &LockedKey,
        subkeys: &GenerationSubkeys,
    ) -> AppResult<Self> {
        let att_vid_hex = security::bytes_to_hex(&subkeys.logical_vault_id);
        let conf_aad = format!("gapacities:conf_dek:v5:{att_vid_hex}");
        let wrapped_conf = security::encrypt_bytes_to_token(
            vmk.as_bytes(),
            subkeys.conf_dek.as_bytes(),
            conf_aad.as_bytes(),
        )?;
        let (w_norm, w_catt) = Self::wrap_att_roots(
            &att_vid_hex,
            vmk,
            &subkeys.conf_dek,
            &subkeys.normal_att_root,
            &subkeys.conf_att_root,
        )?;
        let mut next = self.clone();
        next.attachment_vault_id = if att_vid_hex == self.logical_vault_id {
            None
        } else {
            Some(att_vid_hex)
        };
        next.wrapped_conf_dek_by_vmk = wrapped_conf;
        next.wrapped_normal_att_root_by_vmk = w_norm;
        next.wrapped_conf_att_root_by_conf = w_catt;
        next.updated_at = crate::db::now_iso();
        Ok(next)
    }

    pub fn new_dpapi(
        vmk: &LockedKey,
        conf_dek: &LockedKey,
        auto_lock_minutes: u32,
    ) -> AppResult<Self> {
        let (_, vid) = generate_hex_id_128();
        let (_, did) = generate_hex_id_128();
        let norm_root = LockedKey::random();
        let conf_root = LockedKey::random();
        Self::new_dpapi_full(
            vid,
            did,
            vmk,
            conf_dek,
            &norm_root,
            &conf_root,
            auto_lock_minutes,
        )
    }

    /// Pure builder returning a new DPAPI envelope (preserves existing recovery key & attachment root slots).
    pub fn with_dpapi(&self, vmk: &LockedKey, conf_dek: &LockedKey) -> AppResult<Self> {
        let dpapi_blob = dpapi_protect(vmk.as_bytes())?;
        let att_vid = self.effective_attachment_vault_id();
        let conf_aad = format!("gapacities:conf_dek:v5:{att_vid}");
        let wrapped_conf = security::encrypt_bytes_to_token(
            vmk.as_bytes(),
            conf_dek.as_bytes(),
            conf_aad.as_bytes(),
        )?;
        let mut next = self.clone();
        next.version = ENVELOPE_VERSION;
        next.protection_mode = ProtectionMode::Dpapi;
        next.failed_attempts = 0;
        next.lockout_until_epoch = None;
        next.kdf_salt_b64 = None;
        next.kdf_params = None;
        next.wrapped_vmk_dpapi_b64 = Some(B64.encode(dpapi_blob));
        next.wrapped_vmk_aead = None;
        next.wrapped_device_secret_dpapi_b64 = None;
        next.wrapped_conf_dek_by_vmk = wrapped_conf;
        next.updated_at = crate::db::now_iso();
        Ok(next)
    }

    pub fn rewrap_dpapi(&mut self, vmk: &LockedKey, conf_dek: &LockedKey) -> AppResult<()> {
        *self = self.with_dpapi(vmk, conf_dek)?;
        Ok(())
    }

    /// Pure builder returning a new Passphrase / TwoFactor envelope with self-describing KDF parameters
    /// (can run Argon2id outside locks; preserves recovery key & attachment root slots).
    pub fn with_passphrase(
        &self,
        vmk: &LockedKey,
        conf_dek: &LockedKey,
        passphrase: &str,
        auto_lock_minutes: u32,
        two_factor: bool,
    ) -> AppResult<Self> {
        security::validate_passphrase_strength(passphrase)?;
        let kdf = KdfParams::default_argon2id();
        let salt = security::generate_random_salt();
        let argon2_kek = security::derive_key_with_params(
            passphrase,
            &salt,
            kdf.m_kib,
            kdf.t_cost,
            kdf.p_cost,
        )?;
        let att_vid = self.effective_attachment_vault_id();
        let conf_aad = format!("gapacities:conf_dek:v5:{att_vid}");
        let wrapped_conf = security::encrypt_bytes_to_token(
            vmk.as_bytes(),
            conf_dek.as_bytes(),
            conf_aad.as_bytes(),
        )?;

        let mut next = self.clone();
        next.version = ENVELOPE_VERSION;
        if two_factor {
            let device_secret = LockedKey::random();
            let device_dpapi = dpapi_protect(device_secret.as_bytes())?;
            let combined_kek = derive_two_factor_kek(&argon2_kek, device_secret.as_bytes(), &salt);
            let aad = format!("gapacities:vmk:v5:two_factor:{}", self.logical_vault_id);
            let wrapped_vmk =
                security::encrypt_bytes_to_token(&combined_kek, vmk.as_bytes(), aad.as_bytes())?;
            next.protection_mode = ProtectionMode::TwoFactor;
            next.wrapped_vmk_aead = Some(wrapped_vmk);
            next.wrapped_device_secret_dpapi_b64 = Some(B64.encode(device_dpapi));
        } else {
            let aad = format!("gapacities:vmk:v5:passphrase:{}", self.logical_vault_id);
            let wrapped_vmk =
                security::encrypt_bytes_to_token(&argon2_kek, vmk.as_bytes(), aad.as_bytes())?;
            next.protection_mode = ProtectionMode::Passphrase;
            next.wrapped_vmk_aead = Some(wrapped_vmk);
            next.wrapped_device_secret_dpapi_b64 = None;
        }

        next.auto_lock_minutes = auto_lock_minutes.min(240);
        next.failed_attempts = 0;
        next.lockout_until_epoch = None;
        next.kdf_salt_b64 = Some(B64.encode(salt));
        next.kdf_params = Some(kdf);
        next.wrapped_vmk_dpapi_b64 = None;
        next.wrapped_conf_dek_by_vmk = wrapped_conf;
        next.updated_at = crate::db::now_iso();
        Ok(next)
    }

    pub fn rewrap_passphrase(
        &mut self,
        vmk: &LockedKey,
        conf_dek: &LockedKey,
        passphrase: &str,
        auto_lock_minutes: u32,
        two_factor: bool,
    ) -> AppResult<()> {
        *self = self.with_passphrase(vmk, conf_dek, passphrase, auto_lock_minutes, two_factor)?;
        Ok(())
    }

    /// Generate a fresh 160-bit Recovery Key and return a new envelope wrapping VMK under it.
    pub fn with_recovery_key(&self, vmk: &LockedKey) -> AppResult<(Self, Zeroizing<String>)> {
        let (raw_recovery, formatted) = security::generate_recovery_key_string();
        let rec_kek = hkdf_sha256_32(
            b"gapacities:recovery-salt:v5",
            &*raw_recovery,
            b"gapacities:recovery-kek:v5",
        );
        let aad = format!("gapacities:vmk:v5:recovery:{}", self.logical_vault_id);
        let wrapped =
            security::encrypt_bytes_to_token(&rec_kek, vmk.as_bytes(), aad.as_bytes())?;
        let mut next = self.clone();
        next.wrapped_vmk_recovery_aead = Some(wrapped);
        next.updated_at = crate::db::now_iso();
        Ok((next, formatted))
    }

    pub fn unwrap_with_recovery_key_full(&self, recovery_key: &str) -> AppResult<UnwrappedVaultKeys> {
        let wrapped = self
            .wrapped_vmk_recovery_aead
            .as_deref()
            .ok_or_else(|| AppError::Crypto("このボールトにはリカバリーキーが設定されていません。".into()))?;
        let raw_recovery = security::decode_recovery_key(recovery_key)?;
        let rec_kek = hkdf_sha256_32(
            b"gapacities:recovery-salt:v5",
            &*raw_recovery,
            b"gapacities:recovery-kek:v5",
        );
        let aad = format!("gapacities:vmk:v5:recovery:{}", self.logical_vault_id);
        let raw_vmk =
            security::decrypt_token_for_passphrase(&rec_kek, wrapped, aad.as_bytes())?;
        let vmk = LockedKey::from_slice(&raw_vmk)?;
        self.unwrap_subkeys(vmk)
    }

    pub fn unwrap_with_recovery_key(&self, recovery_key: &str) -> AppResult<(LockedKey, LockedKey)> {
        let full = self.unwrap_with_recovery_key_full(recovery_key)?;
        Ok((full.vmk, full.conf_dek))
    }

    pub fn unwrap_dpapi_full(&self) -> AppResult<UnwrappedVaultKeys> {
        if self.protection_mode != ProtectionMode::Dpapi {
            return Err(AppError::VaultLocked);
        }
        let b64 = self
            .wrapped_vmk_dpapi_b64
            .as_deref()
            .ok_or_else(|| AppError::Crypto("Missing DPAPI wrapped VMK".into()))?;
        let blob = B64
            .decode(b64)
            .map_err(|_| AppError::Crypto("Corrupted DPAPI VMK encoding".into()))?;
        let raw_vmk = dpapi_unprotect(&blob)?;
        let vmk = LockedKey::from_slice(&raw_vmk)?;
        self.unwrap_subkeys(vmk)
    }

    pub fn unwrap_dpapi(&self) -> AppResult<(LockedKey, LockedKey)> {
        let full = self.unwrap_dpapi_full()?;
        Ok((full.vmk, full.conf_dek))
    }

    pub fn verify_and_unwrap_passphrase_full(
        &self,
        passphrase: &str,
    ) -> AppResult<UnwrappedVaultKeys> {
        if self.protection_mode == ProtectionMode::Dpapi {
            return self.unwrap_dpapi_full();
        }
        let salt_b64 = self
            .kdf_salt_b64
            .as_deref()
            .ok_or_else(|| AppError::Crypto("Missing KDF salt".into()))?;
        let salt_vec = B64
            .decode(salt_b64)
            .map_err(|_| AppError::Crypto("Corrupted KDF salt".into()))?;
        if salt_vec.len() != 16 {
            return Err(AppError::Crypto("Invalid KDF salt length".into()));
        }
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&salt_vec);
        let kdf = self.kdf_params.unwrap_or_else(KdfParams::default_argon2id);

        let wrapped_vmk = self
            .wrapped_vmk_aead
            .as_deref()
            .ok_or_else(|| AppError::Crypto("Missing wrapped VMK".into()))?;

        let raw_vmk = match self.protection_mode {
            ProtectionMode::TwoFactor => {
                let dev_b64 = self
                    .wrapped_device_secret_dpapi_b64
                    .as_deref()
                    .ok_or_else(|| AppError::Crypto("Missing 2FA device secret".into()))?;
                let dev_blob = B64
                    .decode(dev_b64)
                    .map_err(|_| AppError::Crypto("Corrupted 2FA device secret".into()))?;
                let dev_raw = dpapi_unprotect(&dev_blob)?;
                let dev_key = LockedKey::from_slice(&dev_raw)?;
                let argon2_kek = security::derive_key_with_params(
                    passphrase,
                    &salt,
                    kdf.m_kib,
                    kdf.t_cost,
                    kdf.p_cost,
                )?;
                let combined_kek = derive_two_factor_kek(&argon2_kek, dev_key.as_bytes(), &salt);
                let aad = format!("gapacities:vmk:v5:two_factor:{}", self.logical_vault_id);
                security::decrypt_token_for_passphrase(&combined_kek, wrapped_vmk, aad.as_bytes())?
            }
            ProtectionMode::Passphrase => {
                let argon2_kek = security::derive_key_with_params(
                    passphrase,
                    &salt,
                    kdf.m_kib,
                    kdf.t_cost,
                    kdf.p_cost,
                )?;
                let aad = format!("gapacities:vmk:v5:passphrase:{}", self.logical_vault_id);
                security::decrypt_token_for_passphrase(&argon2_kek, wrapped_vmk, aad.as_bytes())?
            }
                ProtectionMode::Dpapi | ProtectionMode::HardwareKeystore | ProtectionMode::HardwareTwoFactor => {
                    return Err(AppError::Crypto(
                        "Hardware keystore mode requires hardware secret token".into(),
                    ));
                }
        };

        let vmk = LockedKey::from_slice(&raw_vmk)?;
        self.unwrap_subkeys(vmk)
    }

    pub fn verify_and_unwrap_passphrase(&self, passphrase: &str) -> AppResult<(LockedKey, LockedKey)> {
        let full = self.verify_and_unwrap_passphrase_full(passphrase)?;
        Ok((full.vmk, full.conf_dek))
    }

    /// Create a brand-new HardwareKeystore-protected envelope (Android StrongBox/TEE or Windows TPM)
    /// where `hardware_secret` is a 256-bit secret sealed inside the OS hardware security chip.
    #[allow(clippy::too_many_arguments)]
    pub fn new_hardware_keystore_full(
        logical_vault_id_hex: String,
        device_id_hex: String,
        hardware_secret: &[u8; 32],
        wrapped_hw_blob_b64: String,
        vmk: &LockedKey,
        conf_dek: &LockedKey,
        normal_att_root: &LockedKey,
        conf_att_root: &LockedKey,
        auto_lock_minutes: u32,
    ) -> AppResult<Self> {
        let _ = parse_hex_id_128(&logical_vault_id_hex)?;
        let _ = parse_hex_id_128(&device_id_hex)?;
        let aad = format!("gapacities:vmk:v5:hw_keystore:{logical_vault_id_hex}");
        let wrapped_vmk =
            security::encrypt_bytes_to_token(hardware_secret, vmk.as_bytes(), aad.as_bytes())?;
        let conf_aad = format!("gapacities:conf_dek:v5:{logical_vault_id_hex}");
        let wrapped_conf = security::encrypt_bytes_to_token(
            vmk.as_bytes(),
            conf_dek.as_bytes(),
            conf_aad.as_bytes(),
        )?;
        let (w_norm, w_catt) = Self::wrap_att_roots(
            &logical_vault_id_hex,
            vmk,
            conf_dek,
            normal_att_root,
            conf_att_root,
        )?;
        Ok(Self {
            version: ENVELOPE_VERSION,
            cipher: "chacha20-poly1305".into(),
            logical_vault_id: logical_vault_id_hex,
            attachment_vault_id: None,
            device_id: device_id_hex,
            protection_mode: ProtectionMode::HardwareKeystore,
            auto_lock_minutes: auto_lock_minutes.min(240),
            failed_attempts: 0,
            lockout_until_epoch: None,
            kdf_salt_b64: None,
            kdf_params: None,
            wrapped_vmk_dpapi_b64: None,
            wrapped_vmk_aead: Some(wrapped_vmk),
            wrapped_device_secret_dpapi_b64: Some(wrapped_hw_blob_b64),
            wrapped_vmk_recovery_aead: None,
            wrapped_conf_dek_by_vmk: wrapped_conf,
            wrapped_normal_att_root_by_vmk: w_norm,
            wrapped_conf_att_root_by_conf: w_catt,
            updated_at: crate::db::now_iso(),
        })
    }

    /// Upgrade envelope to True Hardware 2-Factor (`StrongBox AES-256-GCM × Argon2id` or `TPM 2.0 × Argon2id`).
    pub fn with_hardware_two_factor(
        &self,
        vmk: &LockedKey,
        conf_dek: &LockedKey,
        passphrase: &str,
        hardware_secret: &[u8; 32],
        wrapped_hw_blob_b64: String,
        auto_lock_minutes: u32,
    ) -> AppResult<Self> {
        security::validate_passphrase_strength(passphrase)?;
        let kdf = KdfParams::default_argon2id();
        let salt = security::generate_random_salt();
        let argon2_kek =
            security::derive_key_with_params(passphrase, &salt, kdf.m_kib, kdf.t_cost, kdf.p_cost)?;
        let combined_kek = derive_two_factor_kek(&argon2_kek, hardware_secret, &salt);
        let aad = format!(
            "gapacities:vmk:v5:hw_two_factor:{}",
            self.logical_vault_id
        );
        let wrapped_vmk =
            security::encrypt_bytes_to_token(&combined_kek, vmk.as_bytes(), aad.as_bytes())?;
        let att_vid = self.effective_attachment_vault_id();
        let conf_aad = format!("gapacities:conf_dek:v5:{att_vid}");
        let wrapped_conf = security::encrypt_bytes_to_token(
            vmk.as_bytes(),
            conf_dek.as_bytes(),
            conf_aad.as_bytes(),
        )?;

        let mut next = self.clone();
        next.version = ENVELOPE_VERSION;
        next.protection_mode = ProtectionMode::HardwareTwoFactor;
        next.auto_lock_minutes = auto_lock_minutes.min(240);
        next.failed_attempts = 0;
        next.lockout_until_epoch = None;
        next.kdf_salt_b64 = Some(B64.encode(salt));
        next.kdf_params = Some(kdf);
        next.wrapped_vmk_dpapi_b64 = None;
        next.wrapped_vmk_aead = Some(wrapped_vmk);
        next.wrapped_device_secret_dpapi_b64 = Some(wrapped_hw_blob_b64);
        next.wrapped_conf_dek_by_vmk = wrapped_conf;
        next.updated_at = crate::db::now_iso();
        Ok(next)
    }

    pub fn unwrap_hardware_keystore_full(
        &self,
        hardware_secret: &[u8; 32],
    ) -> AppResult<UnwrappedVaultKeys> {
        if self.protection_mode != ProtectionMode::HardwareKeystore {
            return Err(AppError::VaultLocked);
        }
        let wrapped_vmk = self
            .wrapped_vmk_aead
            .as_deref()
            .ok_or_else(|| AppError::Crypto("Missing hardware-wrapped VMK".into()))?;
        let aad = format!("gapacities:vmk:v5:hw_keystore:{}", self.logical_vault_id);
        let raw_vmk =
            security::decrypt_token_for_passphrase(hardware_secret, wrapped_vmk, aad.as_bytes())?;
        let vmk = LockedKey::from_slice(&raw_vmk)?;
        self.unwrap_subkeys(vmk)
    }

    /// Quick-unlock ONLY Normal keys (`vmk` + `normal_att_root`), leaving `conf_dek` & `conf_att_root` unexpanded.
    pub fn unwrap_hardware_keystore_normal_only(
        &self,
        hardware_secret: &[u8; 32],
    ) -> AppResult<(LockedKey, LockedKey, [u8; 16])> {
        if self.protection_mode != ProtectionMode::HardwareKeystore {
            return Err(AppError::VaultLocked);
        }
        let wrapped_vmk = self
            .wrapped_vmk_aead
            .as_deref()
            .ok_or_else(|| AppError::Crypto("Missing hardware-wrapped VMK".into()))?;
        let aad = format!("gapacities:vmk:v5:hw_keystore:{}", self.logical_vault_id);
        let raw_vmk =
            security::decrypt_token_for_passphrase(hardware_secret, wrapped_vmk, aad.as_bytes())?;
        let vmk = LockedKey::from_slice(&raw_vmk)?;
        let att_vid_str = self.effective_attachment_vault_id();
        let logical_vault_id = parse_hex_id_128(att_vid_str)?;
        let norm_aad = format!("gapacities:normal_att_root:v5:{att_vid_str}");
        let norm_raw = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &self.wrapped_normal_att_root_by_vmk,
            norm_aad.as_bytes(),
        )?;
        let normal_att_root = LockedKey::from_slice(&norm_raw)?;
        Ok((vmk, normal_att_root, logical_vault_id))
    }

    /// Step-up unwrap of `(conf_dek, conf_att_root)` from an already-unlocked `vmk`.
    pub fn unwrap_confidential_subkeys(&self, vmk: &LockedKey) -> AppResult<(LockedKey, LockedKey)> {
        let att_vid_str = self.effective_attachment_vault_id();
        let conf_aad = format!("gapacities:conf_dek:v5:{att_vid_str}");
        let conf_raw = security::decrypt_token_to_bytes(
            vmk.as_bytes(),
            &self.wrapped_conf_dek_by_vmk,
            conf_aad.as_bytes(),
        )?;
        let conf_dek = LockedKey::from_slice(&conf_raw)?;
        let catt_aad = format!("gapacities:conf_att_root:v5:{att_vid_str}");
        let catt_raw = security::decrypt_token_to_bytes(
            conf_dek.as_bytes(),
            &self.wrapped_conf_att_root_by_conf,
            catt_aad.as_bytes(),
        )?;
        let conf_att_root = LockedKey::from_slice(&catt_raw)?;
        Ok((conf_dek, conf_att_root))
    }

    pub fn verify_and_unwrap_hardware_two_factor_full(
        &self,
        passphrase: &str,
        hardware_secret: &[u8; 32],
    ) -> AppResult<UnwrappedVaultKeys> {
        if self.protection_mode != ProtectionMode::HardwareTwoFactor {
            return Err(AppError::Validation("Not in hardware 2FA mode".into()));
        }
        let salt_b64 = self
            .kdf_salt_b64
            .as_deref()
            .ok_or_else(|| AppError::Crypto("Missing KDF salt".into()))?;
        let salt_vec = B64
            .decode(salt_b64)
            .map_err(|_| AppError::Crypto("Corrupted KDF salt".into()))?;
        if salt_vec.len() != 16 {
            return Err(AppError::Crypto("Invalid KDF salt length".into()));
        }
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&salt_vec);
        let kdf = self.kdf_params.unwrap_or_else(KdfParams::default_argon2id);
        let wrapped_vmk = self
            .wrapped_vmk_aead
            .as_deref()
            .ok_or_else(|| AppError::Crypto("Missing wrapped VMK".into()))?;
        let argon2_kek =
            security::derive_key_with_params(passphrase, &salt, kdf.m_kib, kdf.t_cost, kdf.p_cost)?;
        let combined_kek = derive_two_factor_kek(&argon2_kek, hardware_secret, &salt);
        let aad = format!(
            "gapacities:vmk:v5:hw_two_factor:{}",
            self.logical_vault_id
        );
        let raw_vmk =
            security::decrypt_token_for_passphrase(&combined_kek, wrapped_vmk, aad.as_bytes())?;
        let vmk = LockedKey::from_slice(&raw_vmk)?;
        self.unwrap_subkeys(vmk)
    }
}

// ---------- Per-Generation Immutable Store Helpers ----------

pub fn new_generation_name(kind: &str) -> String {
    let safe_kind = match kind {
        "live" | "auto" | "manual" | "pre_restore" | "pre_import" => kind,
        _ => "manual",
    };
    let ms = chrono::Utc::now().timestamp_millis().max(0);
    let mut nonce = [0u8; 8];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);
    let hex_nonce = u64::from_le_bytes(nonce);
    format!("{safe_kind}-{ms:013}-{hex_nonce:016x}")
}

pub fn parse_generation_name(name: &str) -> Option<(&str, i64)> {
    let mut parts = name.split('-');
    let kind = parts.next()?;
    let stamp = parts.next()?;
    let nonce = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if !matches!(kind, "live" | "auto" | "manual" | "pre_restore" | "pre_import") {
        return None;
    }
    if stamp.len() != 13 || nonce.len() != 16 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let ts: i64 = stamp.parse().ok()?;
    Some((kind, ts))
}

pub fn wrap_generation_key(vmk: &LockedKey, gen_name: &str, gen_key: &LockedKey) -> AppResult<String> {
    let aad = format!("gapacities:genkey:v3:{gen_name}");
    security::encrypt_bytes_to_token(vmk.as_bytes(), gen_key.as_bytes(), aad.as_bytes())
}

pub fn unwrap_generation_key(vmk: &LockedKey, gen_name: &str, token: &str) -> AppResult<LockedKey> {
    let aad = format!("gapacities:genkey:v3:{gen_name}");
    let raw = security::decrypt_token_to_bytes(vmk.as_bytes(), token.trim(), aad.as_bytes())?;
    LockedKey::from_slice(&raw)
}

pub fn wrap_generation_subkeys(
    vmk: &LockedKey,
    gen_name: &str,
    subkeys: &GenerationSubkeys,
) -> AppResult<String> {
    let mut raw = Zeroizing::new([0u8; 112]);
    raw[0..16].copy_from_slice(&subkeys.logical_vault_id);
    raw[16..48].copy_from_slice(subkeys.conf_dek.as_bytes());
    raw[48..80].copy_from_slice(subkeys.normal_att_root.as_bytes());
    raw[80..112].copy_from_slice(subkeys.conf_att_root.as_bytes());
    let aad = format!("gapacities:gensubkeys:v5:{gen_name}");
    security::encrypt_bytes_to_token(vmk.as_bytes(), &*raw, aad.as_bytes())
}

pub fn unwrap_generation_subkeys(
    vmk: &LockedKey,
    gen_name: &str,
    token: &str,
) -> AppResult<GenerationSubkeys> {
    let aad = format!("gapacities:gensubkeys:v5:{gen_name}");
    let raw = security::decrypt_token_to_bytes(vmk.as_bytes(), token.trim(), aad.as_bytes())?;
    if raw.len() != 112 {
        return Err(AppError::Integrity("Invalid generation subkeys length".into()));
    }
    let mut logical_vault_id = [0u8; 16];
    logical_vault_id.copy_from_slice(&raw[0..16]);
    Ok(GenerationSubkeys {
        logical_vault_id,
        conf_dek: LockedKey::from_slice(&raw[16..48])?,
        normal_att_root: LockedKey::from_slice(&raw[48..80])?,
        conf_att_root: LockedKey::from_slice(&raw[80..112])?,
    })
}

pub fn read_current_generation(vault_dir: &Path) -> AppResult<Option<String>> {
    let p = vault_dir.join(CURRENT_POINTER_FILE);
    if !p.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&p)?;
    let trimmed = raw.trim().to_string();
    if parse_generation_name(&trimmed).is_none() {
        return Err(AppError::Integrity("CURRENT generation pointer is corrupted".into()));
    }
    Ok(Some(trimmed))
}

pub fn write_current_generation(vault_dir: &Path, gen_name: &str) -> AppResult<()> {
    if parse_generation_name(gen_name).is_none() {
        return Err(AppError::Validation("Invalid generation name".into()));
    }
    atomic_write_file(&vault_dir.join(CURRENT_POINTER_FILE), gen_name.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkdf_sha256_matches_rfc5869_vector_1_prefix() {
        // RFC 5869 Test Case 1 (32-byte prefix of 42-byte OKM)
        let ikm = [0x0bu8; 22];
        let salt = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c,
        ];
        let info = [0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9];
        let okm = hkdf_sha256_32(&salt, &ikm, &info);
        let expected_hex = "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf";
        assert_eq!(security::bytes_to_hex(&*okm), expected_hex);
    }

    #[test]
    fn dpapi_and_two_factor_envelope_roundtrip() {
        let vmk = LockedKey::random();
        let conf = LockedKey::random();

        let mut env = VaultKeyEnvelope::new_dpapi(&vmk, &conf, 15).unwrap();
        let (u_vmk, u_conf) = env.unwrap_dpapi().unwrap();
        assert_eq!(u_vmk.as_bytes(), vmk.as_bytes());
        assert_eq!(u_conf.as_bytes(), conf.as_bytes());

        // Upgrade to TwoFactor (DPAPI x Argon2id) + self-describing KDF params
        env.rewrap_passphrase(&vmk, &conf, "TwoFactorStrongPass2026!", 10, true)
            .unwrap();
        assert_eq!(env.protection_mode, ProtectionMode::TwoFactor);
        assert_eq!(env.kdf_params, Some(KdfParams::default_argon2id()));
        assert!(env.unwrap_dpapi().is_err());
        assert!(env.verify_and_unwrap_passphrase("WrongPass2026!").is_err());
        let (u2_vmk, u2_conf) = env
            .verify_and_unwrap_passphrase("TwoFactorStrongPass2026!")
            .unwrap();
        assert_eq!(u2_vmk.as_bytes(), vmk.as_bytes());
        assert_eq!(u2_conf.as_bytes(), conf.as_bytes());

        // Recovery Key survives passphrase rotation and corrupted DPAPI device secret
        let (env_with_rec, rec_key) = env.with_recovery_key(&vmk).unwrap();
        assert!(env_with_rec.has_recovery_key());
        let mut rotated = env_with_rec
            .with_passphrase(&vmk, &conf, "RotatedStrongPass2027!", 15, true)
            .unwrap();
        assert!(rotated.has_recovery_key());
        // Simulate Windows reinstall wiping DPAPI device secret
        rotated.wrapped_device_secret_dpapi_b64 = Some(B64.encode(b"corrupted-dpapi"));
        assert!(rotated.verify_and_unwrap_passphrase("RotatedStrongPass2027!").is_err());
        let (rec_vmk, rec_conf) = rotated.unwrap_with_recovery_key(&rec_key).unwrap();
        assert_eq!(rec_vmk.as_bytes(), vmk.as_bytes());
        assert_eq!(rec_conf.as_bytes(), conf.as_bytes());
    }

    #[test]
    fn generation_name_validation_blocks_traversal() {
        let gen_name = new_generation_name("auto");
        assert!(parse_generation_name(&gen_name).is_some());
        assert!(parse_generation_name("../outside").is_none());
        assert!(parse_generation_name("evil-1234567890123-0123456789abcdef").is_none());
    }
}
