//! Hardened Windows file-handle boundary, reparse-point & ADS rejection, disk-space checks,
//! atomic no-overwrite publishing, and Mark-of-the-Web (`:Zone.Identifier`) handling.
//!
//! Never re-opens validated paths by string: opens once with `FILE_FLAG_OPEN_REPARSE_POINT`,
//! inspects handle type, attributes, volume/file ID, and normalized final path on the live `HANDLE`,
//! then wraps directly into `std::fs::File`.

use std::fs::{self, File};
#[cfg(windows)]
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rand::{rngs::OsRng, RngCore};

use crate::error::{AppError, AppResult};
use crate::security;
use crate::vault_crypto;

/// Windows URL Security Zone classification stored per logical `file_asset` (never stores raw URLs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OriginZone {
    /// Local file without `:Zone.Identifier` ADS.
    LocalUntrusted = 0,
    LocalIntranet = 1,
    TrustedSites = 2,
    /// Downloaded from Internet, Weblink fetch, clipboard paste, or unverified bundle.
    Internet = 3,
    /// Explicitly restricted / untrusted high-risk zone.
    Restricted = 4,
}

impl OriginZone {
    pub fn from_i64(v: i64) -> Self {
        match v {
            0 => OriginZone::LocalUntrusted,
            1 => OriginZone::LocalIntranet,
            2 => OriginZone::TrustedSites,
            4 => OriginZone::Restricted,
            _ => OriginZone::Internet,
        }
    }

    pub fn as_i64(self) -> i64 {
        self as i64
    }

    pub fn requires_motw(self) -> bool {
        matches!(self, OriginZone::Internet | OriginZone::Restricted)
    }
}

#[derive(Debug, Clone)]
pub struct VerifiedSourceMeta {
    pub original_filename: String,
    pub byte_len: u64,
    pub origin_zone: OriginZone,
}

/// Dangerous executable / script / shell-link extensions on Windows requiring explicit user warning on export.
pub fn is_dangerous_executable_ext(filename: &str) -> bool {
    let lower = filename.trim().trim_end_matches(['.', ' ']).to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    if !lower.contains('.') {
        return false;
    }
    matches!(
        ext,
        "exe"
            | "msi"
            | "msp"
            | "mst"
            | "bat"
            | "cmd"
            | "com"
            | "scr"
            | "pif"
            | "ps1"
            | "psm1"
            | "psd1"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "hta"
            | "cpl"
            | "msc"
            | "jar"
            | "lnk"
            | "scf"
            | "url"
            | "reg"
            | "dll"
            | "sys"
            | "drv"
            | "ocx"
            | "appinstaller"
            | "msix"
            | "appx"
            | "gadget"
            | "inf"
    )
}

/// Sanitize and validate a display or export filename (rejects control/Bidi overrides, ADS `:`, path separators,
/// trailing dots/spaces, and Windows reserved device stems).
pub fn sanitize_and_validate_export_filename(name: &str) -> AppResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 200 {
        return Err(AppError::Validation(
            "ファイル名は1〜200文字で指定してください。".into(),
        ));
    }
    if trimmed == "." || trimmed == ".." || trimmed.ends_with('.') || name.ends_with(' ') {
        return Err(AppError::Validation(
            "末尾にピリオドや空白を含むファイル名は使用できません。".into(),
        ));
    }
    for ch in trimmed.chars() {
        if ch.is_control()
            || is_bidi_control_char(ch)
            || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        {
            return Err(AppError::Validation(
                "ファイル名に使用できない文字（パス区切り・コロン・制御文字）が含まれています。".into(),
            ));
        }
    }
    if security::is_windows_reserved_name(trimmed) {
        return Err(AppError::Validation(
            "Windows の予約デバイス名（CON, NUL, COM1 等）は使用できません。".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Sanitize an arbitrary imported filename into a safe display name (preserving readable Unicode while
/// stripping dangerous characters or replacing reserved stems) so strangely named files can still be stored safely.
pub fn normalize_imported_display_name(raw_name: &str) -> String {
    let mut cleaned = String::with_capacity(raw_name.len().min(180));
    for ch in raw_name.chars() {
        if ch.is_control() || is_bidi_control_char(ch) {
            continue;
        }
        if matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
        if cleaned.chars().count() >= 160 {
            break;
        }
    }
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "unnamed_file".to_string();
    }
    if security::is_windows_reserved_name(trimmed) {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

pub fn is_bidi_control_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0x061C
    )
}

pub fn extract_lowercase_ext(filename: &str) -> String {
    let trimmed = filename.trim().trim_end_matches(['.', ' ']);
    match trimmed.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 24 => {
            ext.to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

/// Parse `[ZoneTransfer] ZoneId=<N>` from a bounded `:Zone.Identifier` payload without retaining URLs/referrers.
pub fn parse_zone_identifier_bytes(raw: &[u8]) -> OriginZone {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(4096)]);
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("ZoneId")
            .or_else(|| trimmed.strip_prefix("zoneid"))
            && let Some(val_str) = rest.trim_start().strip_prefix('=')
        {
            let digits: String = val_str
                .trim()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(z) = digits.parse::<u32>() {
                return match z {
                    0 => OriginZone::LocalUntrusted,
                    1 => OriginZone::LocalIntranet,
                    2 => OriginZone::TrustedSites,
                    3 => OriginZone::Internet,
                    _ => OriginZone::Restricted,
                };
            }
            return OriginZone::Internet;
        }
    }
    OriginZone::Internet
}

// =========================================================================================
// Windows Handle-Consistent Implementation
// =========================================================================================

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileBasicInfo, FileRenameInfo, GetDiskFreeSpaceExW,
        GetFileInformationByHandleEx, GetFileType, GetFinalPathNameByHandleW,
        GetVolumeInformationW, SetFileInformationByHandle, CREATE_NEW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_SEQUENTIAL_SCAN,
        FILE_NAME_NORMALIZED, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TYPE_DISK, OPEN_EXISTING, VOLUME_NAME_DOS,
    };

    const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
    const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;
    const DELETE_ACCESS: u32 = 0x0001_0000;
    const FILE_NAMED_STREAMS_FLAG: u32 = 0x0004_0000;

    fn to_wide_null(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn has_named_ads_syntax(p: &Path) -> bool {
        let s = p.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let after_drive = if stripped.len() >= 2 && stripped.as_bytes()[1] == b':' {
            &stripped[2..]
        } else {
            stripped
        };
        after_drive.contains(':')
    }

    fn query_final_dos_path(raw_handle: *mut std::ffi::c_void) -> AppResult<PathBuf> {
        let mut buf = vec![0u16; 1024];
        let len = unsafe {
            GetFinalPathNameByHandleW(
                raw_handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                VOLUME_NAME_DOS | FILE_NAME_NORMALIZED,
            )
        };
        if len == 0 {
            return Err(AppError::Io(format!(
                "GetFinalPathNameByHandleW failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        if (len as usize) >= buf.len() {
            buf.resize((len as usize) + 2, 0);
            let len2 = unsafe {
                GetFinalPathNameByHandleW(
                    raw_handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    VOLUME_NAME_DOS | FILE_NAME_NORMALIZED,
                )
            };
            if len2 == 0 || (len2 as usize) >= buf.len() {
                return Err(AppError::Io("Failed to resolve final handle path".into()));
            }
            buf.truncate(len2 as usize);
        } else {
            buf.truncate(len as usize);
        }
        let os_str = std::ffi::OsString::from_wide(&buf);
        let s = os_str.to_string_lossy();
        if s.starts_with(r"\\?\UNC\") || s.starts_with(r"\\") && !s.starts_with(r"\\?\") {
            return Err(AppError::Validation(
                "ネットワーク共有（UNCパス）のファイルは安全のため拒否されました。".into(),
            ));
        }
        Ok(PathBuf::from(os_str))
    }

    fn check_not_dir_or_reparse(raw_handle: *mut std::ffi::c_void, allow_dir: bool) -> AppResult<()> {
        let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                raw_handle,
                FileBasicInfo,
                (&raw mut basic).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(AppError::Io(format!(
                "GetFileInformationByHandleEx failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        if (basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(AppError::Validation(
                "シンボリックリンクまたはジャンクション（Reparse Point）は拒否されました。".into(),
            ));
        }
        let is_dir = (basic.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
        if is_dir && !allow_dir {
            return Err(AppError::Validation(
                "ディレクトリは単一ファイルとして取り込めません。".into(),
            ));
        }
        if !is_dir && allow_dir {
            return Err(AppError::Validation("対象パスがディレクトリではありません。".into()));
        }
        Ok(())
    }

    fn clean_compare_key(p: &Path) -> String {
        let s = p.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        stripped
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }

    /// Ensure an existing directory handle is not a reparse point and return its resolved DOS path.
    pub fn verify_directory_no_reparse(dir: &Path) -> AppResult<PathBuf> {
        let wide = to_wide_null(dir);
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().into());
        }
        let owned = unsafe { OwnedHandle::from_raw_handle(h.cast()) };
        check_not_dir_or_reparse(owned.as_raw_handle().cast(), true)?;
        let final_path = query_final_dos_path(owned.as_raw_handle().cast())?;
        Ok(final_path)
    }

    fn read_zone_from_resolved_path(final_dos_path: &Path) -> OriginZone {
        let mut ads_os = final_dos_path.as_os_str().to_os_string();
        ads_os.push(":Zone.Identifier");
        let wide = ads_os.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ_ACCESS,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            let err = std::io::Error::last_os_error();
            // ERROR_FILE_NOT_FOUND (2) or ERROR_INVALID_PARAMETER (87) / ERROR_INVALID_FUNCTION (1) on non-ADS FS
            if matches!(err.raw_os_error(), Some(1) | Some(2) | Some(3) | Some(87)) {
                return OriginZone::LocalUntrusted;
            }
            return OriginZone::Internet;
        }
        let mut file = unsafe { File::from_raw_handle(h.cast()) };
        let mut buf = [0u8; 4096];
        let mut total = 0usize;
        while total < buf.len() {
            match file.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(_) => return OriginZone::Internet,
            }
        }
        parse_zone_identifier_bytes(&buf[..total])
    }

    pub fn open_source_file_verified(
        src_path: &Path,
        vault_dir: &Path,
    ) -> AppResult<(File, VerifiedSourceMeta)> {
        if has_named_ads_syntax(src_path) {
            return Err(AppError::Validation(
                "代替データストリーム（ADS）は指定できません。".into(),
            ));
        }
        vault_crypto::validate_local_disk_path(src_path)?;
        vault_crypto::reject_path_inside_vault(src_path, vault_dir)?;

        let wide = to_wide_null(src_path);
        // Deny write/delete sharing while ingesting so no external process mutates the file mid-read!
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ_ACCESS,
                FILE_SHARE_READ,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            let err = std::io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(32) | Some(33)) {
                return Err(AppError::Conflict(
                    "選択したファイルは他のプログラムで使用中です。閉じてから再度お試しください。".into(),
                ));
            }
            return Err(err.into());
        }

        let file = unsafe { File::from_raw_handle(h.cast()) };
        let raw_h = file.as_raw_handle().cast();

        let ftype = unsafe { GetFileType(raw_h) };
        if ftype != FILE_TYPE_DISK {
            return Err(AppError::Validation(
                "通常ディスクファイル以外（パイプ・デバイス等）は取り込めません。".into(),
            ));
        }

        check_not_dir_or_reparse(raw_h, false)?;
        let final_path = query_final_dos_path(raw_h)?;
        if has_named_ads_syntax(&final_path) {
            return Err(AppError::Validation(
                "代替データストリーム（ADS）は取り込めません。".into(),
            ));
        }

        // Reject if intermediate directory junctions redirected into our own vault!
        if vault_dir.exists()
            && let Ok(vault_final) = verify_directory_no_reparse(vault_dir)
        {
            let vf = clean_compare_key(&vault_final);
            let sf = clean_compare_key(&final_path);
            if sf == vf
                || (sf.starts_with(&vf) && sf.as_bytes().get(vf.len()) == Some(&b'\\'))
            {
                return Err(AppError::Validation(
                    "安全のためボールト内部のファイルは取り込めません。".into(),
                ));
            }
        }
        // Reject intermediate directory reparse points along user path if canonical target diverged unexpectedly
        let req_key = clean_compare_key(src_path);
        let fin_key = clean_compare_key(&final_path);
        if !req_key.is_empty() && req_key != fin_key {
            // Check whether parent directory traversed a junction/symlink
            if let Ok(sym) = fs::symlink_metadata(src_path)
                && sym.file_type().is_symlink()
            {
                return Err(AppError::Validation(
                    "シンボリックリンク経由のファイルは取り込めません。".into(),
                ));
            }
            let mut cur = src_path.parent();
            while let Some(p) = cur {
                if p.as_os_str().is_empty() {
                    break;
                }
                if let Ok(m) = fs::symlink_metadata(p) {
                    use std::os::windows::fs::MetadataExt;
                    if (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                        return Err(AppError::Validation(
                            "ジャンクションまたはシンボリックリンク配下のファイルは取り込めません。".into(),
                        ));
                    }
                }
                cur = p.parent();
            }
        }

        let byte_len = file.metadata()?.len();
        let raw_name = src_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let original_filename = normalize_imported_display_name(raw_name);
        let origin_zone = read_zone_from_resolved_path(&final_path);

        Ok((
            file,
            VerifiedSourceMeta {
                original_filename,
                byte_len,
                origin_zone,
            },
        ))
    }

    pub fn open_internal_file_verified(root_dir: &Path, target_path: &Path) -> AppResult<File> {
        let root_final = verify_directory_no_reparse(root_dir)?;
        let wide = to_wide_null(target_path);
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ_ACCESS,
                FILE_SHARE_READ,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_SEQUENTIAL_SCAN,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::NotFound {
                return Err(AppError::NotFound("encrypted blob file".into()));
            }
            return Err(err.into());
        }
        let file = unsafe { File::from_raw_handle(h.cast()) };
        let raw_h = file.as_raw_handle().cast();
        if unsafe { GetFileType(raw_h) } != FILE_TYPE_DISK {
            return Err(AppError::Integrity("Store entry is not a regular disk file".into()));
        }
        check_not_dir_or_reparse(raw_h, false)?;
        let file_final = query_final_dos_path(raw_h)?;

        let rk = clean_compare_key(&root_final);
        let fk = clean_compare_key(&file_final);
        if !(fk.starts_with(&rk) && fk.as_bytes().get(rk.len()) == Some(&b'\\')) {
            return Err(AppError::Integrity(
                "Store entry escaped verified store root (possible reparse attack)".into(),
            ));
        }
        Ok(file)
    }

    pub fn create_exclusive_staging_file(
        staging_dir: &Path,
        ext_suffix: &str,
    ) -> AppResult<(File, PathBuf)> {
        fs::create_dir_all(staging_dir)?;
        let root_final = verify_directory_no_reparse(staging_dir)?;
        let mut rnd = [0u8; 16];
        OsRng.fill_bytes(&mut rnd);
        let fname = format!(".stg_{}{}", security::bytes_to_hex(&rnd), ext_suffix);
        let full_path = staging_dir.join(&fname);
        let wide = to_wide_null(&full_path);

        // Include DELETE_ACCESS so `SetFileInformationByHandle(FileRenameInfo)` can atomically publish the open handle!
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ_ACCESS | GENERIC_WRITE_ACCESS | DELETE_ACCESS,
                0, // Exclusive (zero sharing while staging!)
                std::ptr::null(),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().into());
        }
        let file = unsafe { File::from_raw_handle(h.cast()) };
        let raw_h = file.as_raw_handle().cast();
        check_not_dir_or_reparse(raw_h, false)?;
        let file_final = query_final_dos_path(raw_h)?;
        let rk = clean_compare_key(&root_final);
        let fk = clean_compare_key(&file_final);
        if !(fk.starts_with(&rk) && fk.as_bytes().get(rk.len()) == Some(&b'\\')) {
            let _ = fs::remove_file(&full_path);
            return Err(AppError::Integrity(
                "Staging file escaped staging directory".into(),
            ));
        }
        Ok((file, full_path))
    }

    /// Atomically rename an open staging `File` to `dest_path` with `ReplaceIfExists = FALSE`
    /// (never overwrites an existing target file!). Returns `Ok(false)` if `dest_path` already exists.
    pub fn atomic_publish_no_overwrite(file: &File, dest_path: &Path) -> AppResult<bool> {
        atomic_publish_inner(file, dest_path, false)
    }

    /// Atomically publish an open staging export `File` to `dest_path`.
    /// When `allow_replace_regular == true` (user confirmed replacement in OS Save dialog), verifies
    /// `dest_path` is NOT a directory or reparse point before replacing.
    pub fn atomic_publish_export_handle(
        file: &File,
        dest_path: &Path,
        allow_replace_regular: bool,
    ) -> AppResult<bool> {
        if allow_replace_regular
            && let Ok(meta) = fs::symlink_metadata(dest_path)
        {
            use std::os::windows::fs::MetadataExt;
            if (meta.file_attributes() & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT))
                != 0
            {
                return Err(AppError::Validation(
                    "保存先にフォルダまたはシンボリックリンクは指定できません。".into(),
                ));
            }
        }
        atomic_publish_inner(file, dest_path, allow_replace_regular)
    }

    fn atomic_publish_inner(
        file: &File,
        dest_path: &Path,
        replace_if_exists: bool,
    ) -> AppResult<bool> {
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent)?;
            verify_directory_no_reparse(parent)?;
        }
        file.sync_all()?;

        let dest_wide: Vec<u16> = dest_path.as_os_str().encode_wide().collect();
        let byte_len_chars = dest_wide
            .len()
            .checked_mul(2)
            .ok_or_else(|| AppError::Validation("Destination path too long".into()))?;
        let struct_size = std::mem::size_of::<FILE_RENAME_INFO>() + byte_len_chars;
        let mut aligned = vec![0u64; struct_size.div_ceil(8)];
        let info_ptr = aligned.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        unsafe {
            (*info_ptr).Anonymous.ReplaceIfExists = replace_if_exists;
            (*info_ptr).RootDirectory = std::ptr::null_mut();
            (*info_ptr).FileNameLength = byte_len_chars as u32;
            std::ptr::copy_nonoverlapping(
                dest_wide.as_ptr(),
                (*info_ptr).FileName.as_mut_ptr(),
                dest_wide.len(),
            );
        }

        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle().cast(),
                FileRenameInfo,
                info_ptr.cast(),
                struct_size as u32,
            )
        };
        if ok != 0 {
            return Ok(true);
        }
        let err = std::io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(80) | Some(183)) {
            return Ok(false);
        }
        Err(err.into())
    }

    pub fn check_volume_free_space(
        dir: &Path,
        required_bytes: u64,
        reserve_bytes: u64,
    ) -> AppResult<()> {
        fs::create_dir_all(dir)?;
        let wide = to_wide_null(dir);
        let mut free_avail: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_avail,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let needed = required_bytes.saturating_add(reserve_bytes);
        if free_avail < needed {
            return Err(AppError::Io(format!(
                "ディスクの空き容量が不足しています（必要: {} MiB / 利用可能: {} MiB）。",
                needed / (1024 * 1024),
                free_avail / (1024 * 1024)
            )));
        }
        Ok(())
    }

    pub fn volume_supports_named_streams(dir: &Path) -> AppResult<bool> {
        let final_dir = verify_directory_no_reparse(dir)?;
        let s = final_dir.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        let root_str = if stripped.len() >= 3 && stripped.as_bytes()[1] == b':' {
            format!("{}\\", &stripped[..2])
        } else {
            return Ok(false);
        };
        let wide: Vec<u16> = root_str.encode_utf16().chain(std::iter::once(0)).collect();
        let mut fs_flags: u32 = 0;
        let ok = unsafe {
            GetVolumeInformationW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut fs_flags,
                std::ptr::null_mut(),
                0,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok((fs_flags & FILE_NAMED_STREAMS_FLAG) != 0)
    }

    pub fn write_and_verify_motw(staged_path: &Path, zone: OriginZone) -> AppResult<()> {
        let z_num = match zone {
            OriginZone::Restricted => 4u8,
            _ => 3u8,
        };
        let mut ads_os = staged_path.as_os_str().to_os_string();
        ads_os.push(":Zone.Identifier");
        let wide: Vec<u16> = ads_os.encode_wide().chain(std::iter::once(0)).collect();
        let payload = format!("[ZoneTransfer]\r\nZoneId={z_num}\r\n");

        {
            let h = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_WRITE_ACCESS | GENERIC_READ_ACCESS,
                    0,
                    std::ptr::null(),
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                return Err(AppError::Io(
                    "出力先ファイルシステムに Windows 保護マーク（Zone.Identifier）を付与できませんでした。".into(),
                ));
            }
            let mut ads_file = unsafe { File::from_raw_handle(h.cast()) };
            ads_file.write_all(payload.as_bytes())?;
            ads_file.sync_all()?;
        }

        // Re-verify the written MotW stream before publishing!
        let verified_zone = read_zone_from_resolved_path(staged_path);
        if !verified_zone.requires_motw() {
            return Err(AppError::Integrity(
                "Windows 保護マーク（MotW）の検証に失敗したため出力を中止しました。".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::*;
    use std::ffi::CString;
    use std::fs::OpenOptions;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::OpenOptionsExt;

    fn path_to_cstring(p: &Path) -> AppResult<CString> {
        CString::new(p.as_os_str().as_bytes())
            .map_err(|_| AppError::Validation("Path contains interior NUL byte".into()))
    }

    /// Durable `fsync` on parent directory FD so ext4/f2fs directory entries survive abrupt battery/power loss.
    pub fn fsync_parent_dir(target_path: &Path) -> AppResult<()> {
        let Some(parent) = target_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
            return Ok(());
        };
        let c_parent = path_to_cstring(parent)?;
        let dir_fd = unsafe {
            libc::open(
                c_parent.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if dir_fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let _guard = unsafe { OwnedFd::from_raw_fd(dir_fd) };
        if unsafe { libc::fsync(dir_fd) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }

    fn open_regular_nofollow(path: &Path) -> AppResult<(File, libc::stat)> {
        let c_path = path_to_cstring(path)?;
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(AppError::Validation(
                "Only regular files (non-symlink, non-FIFO, non-socket) are permitted".into(),
            ));
        }
        Ok((file, st))
    }

    /// Verify an Android SAF `ParcelFileDescriptor` (detached `raw_fd`) before ingestion:
    /// - Rejects pipes/sockets/directories (`S_ISREG` required).
    /// - Rejects files owned by our own app UID (`st_uid == getuid()`) when `reject_own_uid` is true,
    ///   completely blocking Android symlink-into-private-data-dir attacks!
    pub fn adopt_verified_external_fd(
        raw_fd: i32,
        display_name: &str,
        origin_zone: OriginZone,
        reject_own_uid: bool,
    ) -> AppResult<(File, VerifiedSourceMeta)> {
        if raw_fd < 0 {
            return Err(AppError::Validation("Invalid file descriptor".into()));
        }
        let file = unsafe { File::from_raw_fd(raw_fd) };
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(AppError::Validation(
                "安全のため通常ファイル以外（パイプ・ソケット・フォルダ）は取り込めません。".into(),
            ));
        }
        if reject_own_uid {
            let own_uid = unsafe { libc::getuid() };
            if st.st_uid == own_uid {
                return Err(AppError::Validation(
                    "アプリ内部領域のファイルは外部取り込みできません（シンボリックリンク防御）。".into(),
                ));
            }
        }
        Ok((
            file,
            VerifiedSourceMeta {
                original_filename: normalize_imported_display_name(display_name),
                byte_len: st.st_size.max(0) as u64,
                origin_zone,
            },
        ))
    }

    pub fn verify_directory_no_reparse(dir: &Path) -> AppResult<PathBuf> {
        let m = fs::symlink_metadata(dir)?;
        if m.file_type().is_symlink() || !m.is_dir() {
            return Err(AppError::Validation("Invalid or symlinked directory".into()));
        }
        Ok(fs::canonicalize(dir)?)
    }

    pub fn open_source_file_verified(
        src_path: &Path,
        vault_dir: &Path,
    ) -> AppResult<(File, VerifiedSourceMeta)> {
        vault_crypto::reject_path_inside_vault(src_path, vault_dir)?;
        let (file, st) = open_regular_nofollow(src_path)?;
        let raw_name = src_path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
        Ok((
            file,
            VerifiedSourceMeta {
                original_filename: normalize_imported_display_name(raw_name),
                byte_len: st.st_size.max(0) as u64,
                origin_zone: OriginZone::LocalUntrusted,
            },
        ))
    }

    pub fn open_internal_file_verified(root_dir: &Path, target_path: &Path) -> AppResult<File> {
        let canon_root = verify_directory_no_reparse(root_dir)?;
        let (file, _) = open_regular_nofollow(target_path)?;
        if let Some(parent) = target_path.parent() {
            let canon_parent = verify_directory_no_reparse(parent)?;
            if !canon_parent.starts_with(&canon_root) {
                return Err(AppError::Integrity(
                    "Internal file escaped vault root boundary".into(),
                ));
            }
        }
        Ok(file)
    }

    pub fn create_exclusive_staging_file(
        staging_dir: &Path,
        ext_suffix: &str,
    ) -> AppResult<(File, PathBuf)> {
        fs::create_dir_all(staging_dir)?;
        verify_directory_no_reparse(staging_dir)?;
        let mut rnd = [0u8; 16];
        OsRng.fill_bytes(&mut rnd);
        let p = staging_dir.join(format!(".stg_{}{}", security::bytes_to_hex(&rnd), ext_suffix));
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(&p)?;
        Ok((f, p))
    }

    /// Atomically publish `staged_path` to `dest_path` using Linux `renameat2(RENAME_NOREPLACE)`
    /// + `fsync(file)` + `fsync(parent_dir)`.
    pub fn atomic_rename_noreplace_unix(staged_path: &Path, dest_path: &Path) -> AppResult<bool> {
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent)?;
            verify_directory_no_reparse(parent)?;
        }
        let c_src = path_to_cstring(staged_path)?;
        let c_dst = path_to_cstring(dest_path)?;

        #[cfg(any(target_os = "android", target_os = "linux"))]
        {
            const RENAME_NOREPLACE: libc::c_uint = 1;
            let rc = unsafe {
                libc::syscall(
                    libc::SYS_renameat2,
                    libc::AT_FDCWD,
                    c_src.as_ptr(),
                    libc::AT_FDCWD,
                    c_dst.as_ptr(),
                    RENAME_NOREPLACE,
                )
            };
            if rc == 0 {
                fsync_parent_dir(dest_path)?;
                return Ok(true);
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EEXIST) {
                return Ok(false);
            }
            return Err(err.into());
        }

        #[cfg(not(any(target_os = "android", target_os = "linux")))]
        {
            if unsafe { libc::link(c_src.as_ptr(), c_dst.as_ptr()) } == 0 {
                let _ = unsafe { libc::unlink(c_src.as_ptr()) };
                fsync_parent_dir(dest_path)?;
                Ok(true)
            } else {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EEXIST) {
                    Ok(false)
                } else {
                    Err(err.into())
                }
            }
        }
    }

    pub fn atomic_publish_no_overwrite(file: &File, dest_path: &Path) -> AppResult<bool> {
        if dest_path.exists() {
            return Ok(false);
        }
        file.sync_all()?;
        Ok(true)
    }

    pub fn atomic_publish_export_handle(
        file: &File,
        dest_path: &Path,
        allow_replace_regular: bool,
    ) -> AppResult<bool> {
        if let Ok(meta) = fs::symlink_metadata(dest_path)
            && (meta.file_type().is_symlink() || meta.is_dir())
        {
            return Err(AppError::Validation(
                "保存先にフォルダまたはシンボリックリンクは指定できません。".into(),
            ));
        }
        if !allow_replace_regular && dest_path.exists() {
            return Ok(false);
        }
        file.sync_all()?;
        Ok(true)
    }

    pub fn check_volume_free_space(
        dir: &Path,
        required_bytes: u64,
        reserve_bytes: u64,
    ) -> AppResult<()> {
        fs::create_dir_all(dir)?;
        let c_dir = path_to_cstring(dir)?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c_dir.as_ptr(), &mut st) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let free_avail = (st.f_bavail as u64).saturating_mul(st.f_frsize as u64);
        let needed = required_bytes.saturating_add(reserve_bytes);
        if free_avail < needed {
            return Err(AppError::Io(format!(
                "ストレージの空き容量が不足しています（必要: {} MiB / 利用可能: {} MiB）。",
                needed / (1024 * 1024),
                free_avail / (1024 * 1024)
            )));
        }
        Ok(())
    }

    pub fn volume_supports_named_streams(_dir: &Path) -> AppResult<bool> {
        Ok(false)
    }

    pub fn write_and_verify_motw(_staged_path: &Path, _zone: OriginZone) -> AppResult<()> {
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
pub use imp::{adopt_verified_external_fd, atomic_rename_noreplace_unix, fsync_parent_dir};

pub use imp::{
    atomic_publish_export_handle, atomic_publish_no_overwrite, check_volume_free_space,
    create_exclusive_staging_file, open_internal_file_verified, open_source_file_verified,
    verify_directory_no_reparse, volume_supports_named_streams, write_and_verify_motw,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_identifier_parser_extracts_strict_zone_without_retaining_url() {
        let internet = b"[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl=https://evil.example/\r\nHostUrl=https://evil.example/a.exe\r\n";
        assert_eq!(parse_zone_identifier_bytes(internet), OriginZone::Internet);

        let restricted = b"[ZoneTransfer]\nZoneId = 4\n";
        assert_eq!(parse_zone_identifier_bytes(restricted), OriginZone::Restricted);

        let local = b"[ZoneTransfer]\r\nZoneId=0\r\n";
        assert_eq!(parse_zone_identifier_bytes(local), OriginZone::LocalUntrusted);

        // Malformed Zone.Identifier defaults conservatively to Internet
        assert_eq!(parse_zone_identifier_bytes(b"garbage"), OriginZone::Internet);
    }

    #[test]
    fn dangerous_extensions_and_export_filename_validation() {
        assert!(is_dangerous_executable_ext("setup.EXE"));
        assert!(is_dangerous_executable_ext("invoice.pdf.lnk"));
        assert!(is_dangerous_executable_ext("script.ps1 "));
        assert!(!is_dangerous_executable_ext("document.pdf"));
        assert!(!is_dangerous_executable_ext("notes.md"));

        assert!(sanitize_and_validate_export_filename("report_2026.pdf").is_ok());
        assert!(sanitize_and_validate_export_filename("CON.txt").is_err());
        assert!(sanitize_and_validate_export_filename("file:ads.txt").is_err());
        assert!(sanitize_and_validate_export_filename("bad\u{202E}gpj.exe").is_err());
        assert!(sanitize_and_validate_export_filename("trailing.").is_err());
    }

    #[test]
    fn verified_source_and_atomic_no_overwrite_publish_roundtrip() {
        let vault_tmp = tempfile::tempdir().unwrap();
        let ext_tmp = tempfile::tempdir().unwrap();

        let src_file = ext_tmp.path().join("sample_doc.pdf");
        fs::write(&src_file, b"%PDF-1.7 sample payload").unwrap();

        // Source inside vault must be rejected!
        let inside = vault_tmp.path().join("inside.txt");
        fs::write(&inside, b"secret").unwrap();
        assert!(open_source_file_verified(&inside, vault_tmp.path()).is_err());

        // Valid external source opens cleanly
        let (mut f, meta) = open_source_file_verified(&src_file, vault_tmp.path()).unwrap();
        assert_eq!(meta.original_filename, "sample_doc.pdf");
        assert_eq!(meta.byte_len, 23);
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).unwrap();
        assert_eq!(buf, b"%PDF-1.7 sample payload");

        // Exclusive staging + atomic publish with ReplaceIfExists=FALSE
        let staging_dir = vault_tmp.path().join("staging");
        let pub_dir = vault_tmp.path().join("blobs").join("ab");
        let dest = pub_dir.join("0123456789abcdef0123456789abcdef.gblob");

        let (mut stg1, _stg1_path) = create_exclusive_staging_file(&staging_dir, ".tmp").unwrap();
        stg1.write_all(b"ciphertext_v1").unwrap();
        assert!(atomic_publish_no_overwrite(&stg1, &dest).unwrap());
        drop(stg1);
        assert_eq!(fs::read(&dest).unwrap(), b"ciphertext_v1");

        // Second publish to the SAME destination must NOT overwrite and must return Ok(false)!
        let (mut stg2, stg2_path) = create_exclusive_staging_file(&staging_dir, ".tmp").unwrap();
        stg2.write_all(b"ciphertext_v2_must_not_clobber").unwrap();
        assert!(!atomic_publish_no_overwrite(&stg2, &dest).unwrap());
        drop(stg2);
        let _ = fs::remove_file(&stg2_path);
        assert_eq!(fs::read(&dest).unwrap(), b"ciphertext_v1");
    }
}
