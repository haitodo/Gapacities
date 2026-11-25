//! Sandboxed Safe-Rust Image Content Disarm & Reconstruction (CDR) Pipeline (`image_sanitizer.rs`).
//!
//! Architecture:
//! 1. **100% Memory-Safe Pure-Rust Decoding (`image` 0.25)**:
//!    - Pre-validates magic bytes & dimensions (`<= 12,000 px` per side, `<= 50,000,000` total pixels)
//!      BEFORE allocating pixel buffers, with `image::Limits` capped at `220 MiB`.
//!    - Applies EXIF orientation (`ImageDecoder::orientation` + `DynamicImage::apply_orientation`),
//!      extracts ONLY the first static frame for animated GIF/WebP (`is_animated_source = true`),
//!      downscales preserving aspect ratio (never upscaling), and re-encodes to a clean metadata-free
//!      8-bit sRGB PNG (`IHDR` + `IDAT` + `IEND` only — stripping 100% of EXIF, GPS, ICC, XMP, and text chunks).
//! 2. **Hardened Windows Subprocess Isolation (`--image-worker`)**:
//!    - Spawned inside a Win32 Job Object (`ActiveProcessLimit = 1`, `ProcessMemoryLimit = 320 MiB`,
//!      `KILL_ON_JOB_CLOSE`, `DIE_ON_UNHANDLED_EXCEPTION`, full `UIRestrictionsClass` blocking clipboard/HWND).
//!    - Before reading a single untrusted byte from `stdin`, the worker irreversibly strips all token privileges,
//!      lowers its own primary token to **Low Mandatory Integrity (`S-1-16-4096`)**, enables exploit mitigations
//!      (`ProhibitDynamicCode`, `DisableExtensionPoints`), and emits a 4-byte `RDY1` handshake.
//!    - Scoped worker reuse strictly within `(session_epoch, space_id, protection)` with a hard `3s` timeout;
//!      immediately killed at the OS kernel level on scope switch, timeout, or vault lock.

use std::io::{Cursor, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use image::codecs::gif::GifDecoder;
use image::codecs::jpeg::JpegDecoder;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngDecoder, PngEncoder};
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, ColorType, DynamicImage, ImageDecoder, ImageEncoder, Limits};
use zeroize::Zeroize;

use crate::error::{AppError, AppResult};
use crate::security;

pub const CDR_POLICY_VERSION: u32 = 1;
pub const MAX_IMAGE_DIMENSION: u32 = 12_000;
pub const MAX_IMAGE_TOTAL_PIXELS: u64 = 50_000_000;
pub const MAX_DECODER_ALLOC_BYTES: u64 = 220 * 1024 * 1024; // 220 MiB inside 320 MiB Job Object
pub const WORKER_TIMEOUT: Duration = Duration::from_secs(3);

const WORKER_REQ_MAGIC: &[u8; 4] = b"IMGW";
const WORKER_READY_MAGIC: &[u8; 4] = b"RDY1";
const MIME_CODE_PNG: u8 = 1;
const MIME_CODE_WEBP: u8 = 2;

#[derive(Debug, Clone)]
pub struct SanitizedImageOutput {
    pub bytes: Vec<u8>,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub is_animated_source: bool,
}

impl SanitizedImageOutput {
    /// Pack metadata + clean image bytes for `.gthumb` encrypted storage:
    /// `[4B width BE][4B height BE][1B is_animated][1B mime_code][clean_bytes...]`
    pub fn to_cache_payload(&self) -> Vec<u8> {
        let mime_code = if self.mime_type == "image/webp" {
            MIME_CODE_WEBP
        } else {
            MIME_CODE_PNG
        };
        let mut out = Vec::with_capacity(10 + self.bytes.len());
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.push(u8::from(self.is_animated_source));
        out.push(mime_code);
        out.extend_from_slice(&self.bytes);
        out
    }

    pub fn from_cache_payload(raw: &[u8]) -> Option<Self> {
        if raw.len() <= 10 {
            return None;
        }
        let width = u32::from_be_bytes(raw[0..4].try_into().ok()?);
        let height = u32::from_be_bytes(raw[4..8].try_into().ok()?);
        if width == 0 || height == 0 {
            return None;
        }
        let is_animated_source = raw[8] != 0;
        let mime_type = match raw[9] {
            MIME_CODE_WEBP => "image/webp".to_string(),
            MIME_CODE_PNG => "image/png".to_string(),
            _ => return None,
        };
        Some(Self {
            bytes: raw[10..].to_vec(),
            mime_type,
            width,
            height,
            is_animated_source,
        })
    }
}

fn check_dimensions(w: u32, h: u32) -> AppResult<()> {
    if w == 0 || h == 0 {
        return Err(AppError::Validation("画像の寸法が不正（0px）です。".into()));
    }
    if w > MAX_IMAGE_DIMENSION || h > MAX_IMAGE_DIMENSION {
        return Err(AppError::Validation(format!(
            "画像の縦横サイズが表示上限（{MAX_IMAGE_DIMENSION}px）を超えています。"
        )));
    }
    let total = u64::from(w) * u64::from(h);
    if total > MAX_IMAGE_TOTAL_PIXELS {
        return Err(AppError::Validation(
            "画像の総画素数が上限（5,000万画素）を超えています（展開ボム防止）。".into(),
        ));
    }
    Ok(())
}

fn decoder_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODER_ALLOC_BYTES);
    limits
}

/// Pure-Rust Content Disarm & Reconstruction (CDR) in memory.
/// Strips 100% of source metadata chunks, normalizes EXIF orientation, extracts static frame 0 for animations,
/// resizes down to `max_edge` (never upscaling), and re-encodes to clean 8-bit PNG.
pub fn sanitize_image_bytes_in_memory(
    raw_bytes: &[u8],
    max_edge: u32,
) -> AppResult<SanitizedImageOutput> {
    if raw_bytes.is_empty() || raw_bytes.len() > security::MAX_MEDIA_BYTES {
        return Err(AppError::Validation(
            "画像データが空か、上限（32 MiB）を超えています。".into(),
        ));
    }
    let clamped_edge = max_edge.clamp(64, 4096);
    let mime = security::sniff_safe_image_mime(raw_bytes)?;
    let limits = decoder_limits();

    let (mut img, is_animated_source) = match mime {
        "image/png" => {
            let mut dec = PngDecoder::with_limits(Cursor::new(raw_bytes), limits)
                .map_err(|e| AppError::Validation(format!("PNG デコードエラー: {e}")))?;
            let (w, h) = dec.dimensions();
            check_dimensions(w, h)?;
            let orient = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
            // Detect APNG (`acTL` chunk before `IDAT`) so UI can badge animated PNGs too
            let is_apng = contains_apng_actl(raw_bytes);
            let mut dyn_img = DynamicImage::from_decoder(dec)
                .map_err(|e| AppError::Validation(format!("PNG ピクセル展開エラー: {e}")))?;
            dyn_img.apply_orientation(orient);
            (dyn_img, is_apng)
        }
        "image/jpeg" => {
            let mut dec = JpegDecoder::new(Cursor::new(raw_bytes))
                .map_err(|e| AppError::Validation(format!("JPEG デコードエラー: {e}")))?;
            dec.set_limits(limits)
                .map_err(|e| AppError::Validation(format!("JPEG メモリ制限超過: {e}")))?;
            let (w, h) = dec.dimensions();
            check_dimensions(w, h)?;
            let orient = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
            let mut dyn_img = DynamicImage::from_decoder(dec)
                .map_err(|e| AppError::Validation(format!("JPEG ピクセル展開エラー: {e}")))?;
            dyn_img.apply_orientation(orient);
            (dyn_img, false)
        }
        "image/gif" => {
            let mut dec = GifDecoder::new(Cursor::new(raw_bytes))
                .map_err(|e| AppError::Validation(format!("GIF デコードエラー: {e}")))?;
            dec.set_limits(limits)
                .map_err(|e| AppError::Validation(format!("GIF メモリ制限超過: {e}")))?;
            let (w, h) = dec.dimensions();
            check_dimensions(w, h)?;
            let mut frames = dec.into_frames();
            let first = frames
                .next()
                .ok_or_else(|| AppError::Validation("GIF フレームが空です。".into()))?
                .map_err(|e| AppError::Validation(format!("GIF 先頭フレーム展開エラー: {e}")))?;
            let has_more = frames.next().is_some();
            (DynamicImage::ImageRgba8(first.into_buffer()), has_more)
        }
        "image/webp" => {
            let mut dec = WebPDecoder::new(Cursor::new(raw_bytes))
                .map_err(|e| AppError::Validation(format!("WebP デコードエラー: {e}")))?;
            dec.set_limits(limits)
                .map_err(|e| AppError::Validation(format!("WebP メモリ制限超過: {e}")))?;
            let (w, h) = dec.dimensions();
            check_dimensions(w, h)?;
            let orient = dec.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
            let is_anim = dec.has_animation();
            let mut dyn_img = if is_anim {
                let mut frames = dec.into_frames();
                let first = frames
                    .next()
                    .ok_or_else(|| AppError::Validation("アニメーション WebP フレームが空です。".into()))?
                    .map_err(|e| AppError::Validation(format!("WebP 先頭フレーム展開エラー: {e}")))?;
                DynamicImage::ImageRgba8(first.into_buffer())
            } else {
                DynamicImage::from_decoder(dec)
                    .map_err(|e| AppError::Validation(format!("WebP ピクセル展開エラー: {e}")))?
            };
            dyn_img.apply_orientation(orient);
            (dyn_img, is_anim)
        }
        _ => {
            return Err(AppError::Validation(
                "未対応の画像形式です（PNG / JPEG / GIF / WebP のみ対応）。".into(),
            ))
        }
    };

    let (cur_w, cur_h) = (img.width(), img.height());
    if cur_w > clamped_edge || cur_h > clamped_edge {
        img = img.resize(clamped_edge, clamped_edge, FilterType::Lanczos3);
    }

    let out_w = img.width().max(1);
    let out_h = img.height().max(1);

    // Normalize to 8-bit RGB or RGBA buffer and re-encode to clean PNG (`IHDR` + `IDAT` + `IEND` only)
    let has_alpha = img.color().has_alpha();
    let mut clean_png = Vec::with_capacity((out_w as usize) * (out_h as usize) / 2 + 256);
    let encoder = PngEncoder::new_with_quality(
        &mut clean_png,
        CompressionType::Fast,
        PngFilterType::Adaptive,
    );
    if has_alpha {
        let rgba = img.to_rgba8();
        encoder
            .write_image(rgba.as_raw(), out_w, out_h, ColorType::Rgba8.into())
            .map_err(|e| AppError::Io(format!("無害化 PNG エンコード失敗: {e}")))?;
    } else {
        let rgb = img.to_rgb8();
        encoder
            .write_image(rgb.as_raw(), out_w, out_h, ColorType::Rgb8.into())
            .map_err(|e| AppError::Io(format!("無害化 PNG エンコード失敗: {e}")))?;
    }

    Ok(SanitizedImageOutput {
        bytes: clean_png,
        mime_type: "image/png".to_string(),
        width: out_w,
        height: out_h,
        is_animated_source,
    })
}

fn contains_apng_actl(png_bytes: &[u8]) -> bool {
    if png_bytes.len() < 33 || &png_bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return false;
    }
    let mut pos = 8usize;
    while pos + 12 <= png_bytes.len() {
        let len = u32::from_be_bytes([
            png_bytes[pos],
            png_bytes[pos + 1],
            png_bytes[pos + 2],
            png_bytes[pos + 3],
        ]) as usize;
        let ctype = &png_bytes[pos + 4..pos + 8];
        if ctype == b"acTL" {
            return true;
        }
        if ctype == b"IDAT" || ctype == b"IEND" {
            return false;
        }
        let Some(next) = pos.checked_add(12).and_then(|v| v.checked_add(len)) else {
            return false;
        };
        pos = next;
    }
    false
}

// =========================================================================================
// Windows Process Sandbox Primitives (`--image-worker` Subprocess)
// =========================================================================================

#[cfg(target_os = "windows")]
mod win_sandbox {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, AllocateAndInitializeSid, FreeSid, SetTokenInformation,
        TokenIntegrityLevel, SID_IDENTIFIER_AUTHORITY, TOKEN_ADJUST_DEFAULT,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicUIRestrictions,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_BASIC_UI_RESTRICTIONS, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
        JOB_OBJECT_UILIMIT_DISPLAYSETTINGS, JOB_OBJECT_UILIMIT_EXITWINDOWS,
        JOB_OBJECT_UILIMIT_GLOBALATOMS, JOB_OBJECT_UILIMIT_HANDLES,
        JOB_OBJECT_UILIMIT_READCLIPBOARD, JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS,
        JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcessToken, ProcessDynamicCodePolicy,
        ProcessExtensionPointDisablePolicy, SetProcessMitigationPolicy, CREATE_NO_WINDOW,
    };

    const SECURITY_MANDATORY_LABEL_AUTHORITY: SID_IDENTIFIER_AUTHORITY = SID_IDENTIFIER_AUTHORITY {
        Value: [0, 0, 0, 0, 0, 16],
    };
    const SECURITY_MANDATORY_LOW_RID: u32 = 0x0000_1000;
    const SE_GROUP_INTEGRITY_ATTR: u32 = 0x0000_0020;

    #[repr(C)]
    struct MitigationPolicyDword {
        flags: u32,
    }

    /// Irreversibly strip all token privileges, drop to Low Integrity (`S-1-16-4096`), and enable
    /// process exploit mitigations BEFORE the worker reads any untrusted bytes from `stdin`.
    pub fn lock_down_current_worker_process() -> Result<(), String> {
        unsafe {
            let mut h_token: HANDLE = std::ptr::null_mut();
            let opened = OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_ADJUST_DEFAULT | TOKEN_QUERY,
                &mut h_token,
            );
            if opened == 0 || h_token.is_null() {
                return Err(format!(
                    "OpenProcessToken failed: {}",
                    std::io::Error::last_os_error()
                ));
            }

            // 1. Strip all privileges on the worker token
            let _ = AdjustTokenPrivileges(
                h_token,
                1, // DisableAllPrivileges = TRUE
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );

            // 2. Irreversibly lower token integrity to Low Mandatory Integrity (`S-1-16-4096`)
            let mut low_sid: *mut std::ffi::c_void = std::ptr::null_mut();
            let sid_ok = AllocateAndInitializeSid(
                &SECURITY_MANDATORY_LABEL_AUTHORITY,
                1,
                SECURITY_MANDATORY_LOW_RID,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                &mut low_sid,
            );
            if sid_ok == 0 || low_sid.is_null() {
                CloseHandle(h_token);
                return Err("AllocateAndInitializeSid(Low) failed".into());
            }

            let tml = TOKEN_MANDATORY_LABEL {
                Label: windows_sys::Win32::Security::SID_AND_ATTRIBUTES {
                    Sid: low_sid,
                    Attributes: SE_GROUP_INTEGRITY_ATTR,
                },
            };
            // Size includes TOKEN_MANDATORY_LABEL + 1-subauthority SID (12 bytes)
            let sid_len = 8 + 4; // REVISION(1)+SUBAUTH_COUNT(1)+AUTH(6) + 1*DWORD(4)
            let tml_size = (std::mem::size_of::<TOKEN_MANDATORY_LABEL>() + sid_len) as u32;
            let set_ok = SetTokenInformation(
                h_token,
                TokenIntegrityLevel,
                (&raw const tml).cast(),
                tml_size,
            );
            FreeSid(low_sid);
            CloseHandle(h_token);
            if set_ok == 0 {
                return Err(format!(
                    "SetTokenInformation(LowIntegrity) failed: {}",
                    std::io::Error::last_os_error()
                ));
            }

            // 3. Apply process exploit mitigations (ProhibitDynamicCode + DisableExtensionPoints)
            let dyn_code = MitigationPolicyDword { flags: 1 };
            let _ = SetProcessMitigationPolicy(
                ProcessDynamicCodePolicy,
                (&raw const dyn_code).cast(),
                std::mem::size_of::<MitigationPolicyDword>(),
            );

            let ext_pt = MitigationPolicyDword { flags: 1 };
            let _ = SetProcessMitigationPolicy(
                ProcessExtensionPointDisablePolicy,
                (&raw const ext_pt).cast(),
                std::mem::size_of::<MitigationPolicyDword>(),
            );
        }
        Ok(())
    }

    pub fn create_worker_job_object() -> AppResult<OwnedHandle> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(AppError::Io(format!(
                    "CreateJobObjectW failed: {}",
                    std::io::Error::last_os_error()
                )));
            }
            let owned = OwnedHandle::from_raw_handle(job.cast());

            let mut ext: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            ext.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                | JOB_OBJECT_LIMIT_PROCESS_MEMORY
                | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
            ext.BasicLimitInformation.ActiveProcessLimit = 1;
            ext.ProcessMemoryLimit = 320 * 1024 * 1024; // 320 MiB commit cap

            let ok_ext = SetInformationJobObject(
                owned.as_raw_handle().cast(),
                JobObjectExtendedLimitInformation,
                (&raw const ext).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok_ext == 0 {
                return Err(AppError::Io(format!(
                    "SetInformationJobObject(Limits) failed: {}",
                    std::io::Error::last_os_error()
                )));
            }

            let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
                UIRestrictionsClass: JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                    | JOB_OBJECT_UILIMIT_EXITWINDOWS
                    | JOB_OBJECT_UILIMIT_GLOBALATOMS
                    | JOB_OBJECT_UILIMIT_HANDLES
                    | JOB_OBJECT_UILIMIT_READCLIPBOARD
                    | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                    | JOB_OBJECT_UILIMIT_WRITECLIPBOARD,
            };
            let _ = SetInformationJobObject(
                owned.as_raw_handle().cast(),
                JobObjectBasicUIRestrictions,
                (&raw const ui).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_UI_RESTRICTIONS>() as u32,
            );

            Ok(owned)
        }
    }

    pub fn spawn_sandboxed_worker_cmd(exe: &std::path::Path) -> AppResult<(OwnedHandle, Child)> {
        let job = create_worker_job_object()?;
        let mut child = Command::new(exe)
            .arg("--image-worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| AppError::Io(format!("Failed to spawn image sanitizer worker: {e}")))?;

        let assigned = unsafe {
            AssignProcessToJobObject(job.as_raw_handle().cast(), child.as_raw_handle().cast())
        };
        if assigned == 0 {
            let err = std::io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(AppError::Io(format!(
                "AssignProcessToJobObject failed: {err}"
            )));
        }
        Ok((job, child))
    }
}

/// Entrypoint executed when `Gapacities.exe --image-worker` starts.
/// Locks down OS token/mitigations FIRST, emits `RDY1`, then processes framed CDR requests until EOF.
pub fn run_worker_stdio_loop() -> i32 {
    #[cfg(target_os = "windows")]
    {
        if win_sandbox::lock_down_current_worker_process().is_err() {
            return 71;
        }
    }

    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();

    if stdout.write_all(WORKER_READY_MAGIC).is_err() || stdout.flush().is_err() {
        return 72;
    }

    let mut hdr = [0u8; 12];
    loop {
        match stdin.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return 0,
            Err(_) => return 73,
        }
        if &hdr[0..4] != WORKER_REQ_MAGIC {
            return 74;
        }
        let max_edge = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let raw_len = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
        if raw_len == 0 || raw_len > security::MAX_MEDIA_BYTES {
            return 75;
        }

        let mut raw_buf = vec![0u8; raw_len];
        if stdin.read_exact(&mut raw_buf).is_err() {
            raw_buf.zeroize();
            return 76;
        }

        let outcome = std::panic::catch_unwind(|| sanitize_image_bytes_in_memory(&raw_buf, max_edge));
        raw_buf.zeroize();

        let write_ok = match outcome {
            Ok(Ok(mut out)) => {
                let mime_code = if out.mime_type == "image/webp" {
                    MIME_CODE_WEBP
                } else {
                    MIME_CODE_PNG
                };
                let mut resp_hdr = [0u8; 15];
                resp_hdr[0] = 1u8;
                resp_hdr[1..5].copy_from_slice(&out.width.to_be_bytes());
                resp_hdr[5..9].copy_from_slice(&out.height.to_be_bytes());
                resp_hdr[9] = u8::from(out.is_animated_source);
                resp_hdr[10] = mime_code;
                resp_hdr[11..15].copy_from_slice(&(out.bytes.len() as u32).to_be_bytes());
                let res = stdout
                    .write_all(&resp_hdr)
                    .and_then(|_| stdout.write_all(&out.bytes))
                    .and_then(|_| stdout.flush());
                out.bytes.zeroize();
                res.is_ok()
            }
            Ok(Err(err)) => {
                let msg = err.to_string();
                let mb = msg.as_bytes();
                let len = mb.len().min(4096);
                stdout
                    .write_all(&[0u8])
                    .and_then(|_| stdout.write_all(&(len as u32).to_be_bytes()))
                    .and_then(|_| stdout.write_all(&mb[..len]))
                    .and_then(|_| stdout.flush())
                    .is_ok()
            }
            Err(_) => {
                let msg = b"Image decoder panicked on malformed input";
                stdout
                    .write_all(&[0u8])
                    .and_then(|_| stdout.write_all(&(msg.len() as u32).to_be_bytes()))
                    .and_then(|_| stdout.write_all(msg))
                    .and_then(|_| stdout.flush())
                    .is_ok()
            }
        };

        if !write_ok {
            return 77;
        }
    }
}

// =========================================================================================
// Host-Side Scoped Worker Pool (`(session_epoch, space_id, protection)`)
// =========================================================================================

struct WorkerIoReq {
    raw_bytes: Vec<u8>,
    max_edge: u32,
    reply_tx: mpsc::Sender<AppResult<SanitizedImageOutput>>,
}

struct ActiveWorkerHandle {
    epoch: u64,
    space_id: String,
    protection: u8,
    req_tx: Option<mpsc::Sender<WorkerIoReq>>,
    #[cfg(target_os = "windows")]
    _job: Option<std::os::windows::io::OwnedHandle>,
    child: Option<Child>,
}

impl Drop for ActiveWorkerHandle {
    fn drop(&mut self) {
        self.req_tx = None;
        // Dropping `_job` on Windows triggers `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` immediately!
        #[cfg(target_os = "windows")]
        {
            self._job = None;
        }
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn exchange_over_pipes(
    stdin: &mut ChildStdin,
    stdout: &mut ChildStdout,
    raw_bytes: &[u8],
    max_edge: u32,
) -> AppResult<SanitizedImageOutput> {
    let mut hdr = [0u8; 12];
    hdr[0..4].copy_from_slice(WORKER_REQ_MAGIC);
    hdr[4..8].copy_from_slice(&max_edge.to_be_bytes());
    hdr[8..12].copy_from_slice(&(raw_bytes.len() as u32).to_be_bytes());
    stdin.write_all(&hdr)?;
    stdin.write_all(raw_bytes)?;
    stdin.flush()?;

    let mut status = [0u8; 1];
    stdout.read_exact(&mut status)?;
    if status[0] == 1 {
        let mut meta = [0u8; 14];
        stdout.read_exact(&mut meta)?;
        let width = u32::from_be_bytes([meta[0], meta[1], meta[2], meta[3]]);
        let height = u32::from_be_bytes([meta[4], meta[5], meta[6], meta[7]]);
        let is_animated_source = meta[8] != 0;
        let mime_type = match meta[9] {
            MIME_CODE_WEBP => "image/webp".to_string(),
            _ => "image/png".to_string(),
        };
        let out_len = u32::from_be_bytes([meta[10], meta[11], meta[12], meta[13]]) as usize;
        if out_len == 0 || out_len > 64 * 1024 * 1024 {
            return Err(AppError::Integrity(
                "Sanitizer worker returned invalid image byte length".into(),
            ));
        }
        let mut out_bytes = vec![0u8; out_len];
        stdout.read_exact(&mut out_bytes)?;
        Ok(SanitizedImageOutput {
            bytes: out_bytes,
            mime_type,
            width,
            height,
            is_animated_source,
        })
    } else {
        let mut elen_buf = [0u8; 4];
        stdout.read_exact(&mut elen_buf)?;
        let elen = (u32::from_be_bytes(elen_buf) as usize).min(4096);
        let mut ebytes = vec![0u8; elen];
        stdout.read_exact(&mut ebytes)?;
        let msg = String::from_utf8_lossy(&ebytes).to_string();
        Err(AppError::Validation(msg))
    }
}

fn spawn_scoped_worker(epoch: u64, space_id: &str, protection: u8) -> AppResult<ActiveWorkerHandle> {
    // Under `cargo test`, `current_exe()` is the `libtest` runner rather than `gapacities.exe`;
    // run the identical bounded CDR worker loop on an isolated panics-caught thread with 3s timeout.
    if cfg!(test) {
        let (req_tx, req_rx) = mpsc::channel::<WorkerIoReq>();
        std::thread::spawn(move || {
            while let Ok(mut req) = req_rx.recv() {
                let res = std::panic::catch_unwind(|| {
                    sanitize_image_bytes_in_memory(&req.raw_bytes, req.max_edge)
                });
                req.raw_bytes.zeroize();
                let mapped = match res {
                    Ok(r) => r,
                    Err(_) => Err(AppError::Validation("Image decoder panicked".into())),
                };
                let _ = req.reply_tx.send(mapped);
            }
        });
        return Ok(ActiveWorkerHandle {
            epoch,
            space_id: space_id.to_string(),
            protection,
            req_tx: Some(req_tx),
            #[cfg(target_os = "windows")]
            _job: None,
            child: None,
        });
    }

    let exe = std::env::current_exe()?;
    #[cfg(target_os = "windows")]
    let (job, mut child) = win_sandbox::spawn_sandboxed_worker_cmd(&exe)?;
    #[cfg(not(target_os = "windows"))]
    let mut child = Command::new(&exe)
        .arg("--image-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| AppError::Io("Missing worker stdin pipe".into()))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Io("Missing worker stdout pipe".into()))?;

    // Wait up to 3s for worker lockdown handshake (`RDY1`)
    let (rdy_tx, rdy_rx) = mpsc::channel();
    let (req_tx, req_rx) = mpsc::channel::<WorkerIoReq>();
    std::thread::spawn(move || {
        let mut rdy = [0u8; 4];
        if stdout.read_exact(&mut rdy).is_err() || &rdy != WORKER_READY_MAGIC {
            let _ = rdy_tx.send(Err(AppError::Io(
                "Image sanitizer worker failed security lockdown handshake".into(),
            )));
            return;
        }
        let _ = rdy_tx.send(Ok(()));

        while let Ok(mut req) = req_rx.recv() {
            let res = exchange_over_pipes(&mut stdin, &mut stdout, &req.raw_bytes, req.max_edge);
            req.raw_bytes.zeroize();
            let fatal = matches!(res, Err(AppError::Io(_)) | Err(AppError::Integrity(_)));
            let _ = req.reply_tx.send(res);
            if fatal {
                break;
            }
        }
    });

    match rdy_rx.recv_timeout(WORKER_TIMEOUT) {
        Ok(Ok(())) => Ok(ActiveWorkerHandle {
            epoch,
            space_id: space_id.to_string(),
            protection,
            req_tx: Some(req_tx),
            #[cfg(target_os = "windows")]
            _job: Some(job),
            child: Some(child),
        }),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(AppError::Io(
            "Image sanitizer worker startup timed out".into(),
        )),
    }
}

/// Thread-safe host pool maintaining at most 1 warm sandboxed worker strictly matching
/// `(session_epoch, space_id, protection)`. Never shares a worker process across spaces or
/// between normal (`0`) and confidential (`1`) domains!
#[derive(Default)]
pub struct ScopedSanitizerPool {
    inner: Mutex<Option<ActiveWorkerHandle>>,
}

impl ScopedSanitizerPool {
    pub fn kill_all(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            *guard = None;
        }
    }

    pub fn sanitize_scoped(
        &self,
        epoch_atom: &Arc<AtomicU64>,
        expected_epoch: u64,
        space_id: &str,
        protection: u8,
        raw_bytes: &[u8],
        max_edge: u32,
    ) -> AppResult<SanitizedImageOutput> {
        if epoch_atom.load(Ordering::SeqCst) != expected_epoch {
            self.kill_all();
            return Err(AppError::VaultLocked);
        }

        let mut guard = self
            .inner
            .lock()
            .map_err(|_| AppError::Io("Sanitizer pool mutex poisoned".into()))?;

        let needs_respawn = match guard.as_ref() {
            Some(w) => {
                w.epoch != expected_epoch
                    || w.space_id != space_id
                    || w.protection != protection
                    || w.req_tx.is_none()
            }
            None => true,
        };
        if needs_respawn {
            // Drop previous worker first (kills OS Job Object immediately before spawning new scope!)
            *guard = None;
            *guard = Some(spawn_scoped_worker(expected_epoch, space_id, protection)?);
        }

        let (reply_tx, reply_rx) = mpsc::channel();
        let send_ok = guard
            .as_ref()
            .and_then(|w| w.req_tx.as_ref())
            .is_some_and(|tx| {
                tx.send(WorkerIoReq {
                    raw_bytes: raw_bytes.to_vec(),
                    max_edge,
                    reply_tx,
                })
                .is_ok()
            });

        if !send_ok {
            *guard = None;
            return Err(AppError::Io("Sanitizer worker channel closed".into()));
        }

        let outcome = match reply_rx.recv_timeout(WORKER_TIMEOUT) {
            Ok(Ok(out)) => Ok(out),
            Ok(Err(e)) => {
                if matches!(e, AppError::Io(_) | AppError::Integrity(_)) {
                    *guard = None;
                }
                Err(e)
            }
            Err(_) => {
                // Hard 3s timeout exceeded -> immediately drop & terminate the Job Object!
                *guard = None;
                Err(AppError::Validation(
                    "画像の無害化処理がタイムアウト（3秒上限）したため中断しました。".into(),
                ))
            }
        };

        if epoch_atom.load(Ordering::SeqCst) != expected_epoch {
            *guard = None;
            return Err(AppError::VaultLocked);
        }

        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn cdr_strips_png_ancillary_chunks_and_resizes_without_upscaling() {
        // Build a 100x50 RGBA image and inject a fake tEXt metadata chunk into raw PNG bytes
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(100, 50, |x, y| {
            Rgba([(x * 2) as u8, (y * 4) as u8, 180, 255])
        });
        let mut raw_png = Vec::new();
        PngEncoder::new(&mut raw_png)
            .write_image(img.as_raw(), 100, 50, ColorType::Rgba8.into())
            .unwrap();

        // Inject a tEXt chunk ("Comment\0SecretGPSData") right before IEND
        let iend_pos = raw_png.len() - 12;
        let payload = b"Comment\0SecretGPSLocation=35.6895,139.6917";
        let mut with_meta = Vec::new();
        with_meta.extend_from_slice(&raw_png[..iend_pos]);
        with_meta.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        with_meta.extend_from_slice(b"tEXt");
        with_meta.extend_from_slice(payload);
        // CRC32 for tEXt isn't even needed if png decoder ignores ancillary or let's compute valid CRC32?
        // Wait: `png` crate verifies CRC on ancillary chunks or skips; let's compute IEEE CRC32 so it's a 100% valid PNG!
        let crc = crc32_ieee(b"tEXt", payload);
        with_meta.extend_from_slice(&crc.to_be_bytes());
        with_meta.extend_from_slice(&raw_png[iend_pos..]);

        assert!(with_meta
            .windows(b"SecretGPSLocation".len())
            .any(|w| w == b"SecretGPSLocation"));

        // 1. `max_edge = 384` MUST NOT upscale 100x50 -> stays 100x50, and strips SecretGPSLocation!
        let clean_small = sanitize_image_bytes_in_memory(&with_meta, 384).unwrap();
        assert_eq!(clean_small.width, 100);
        assert_eq!(clean_small.height, 50);
        assert!(!clean_small.is_animated_source);
        assert!(!clean_small
            .bytes
            .windows(b"SecretGPSLocation".len())
            .any(|w| w == b"SecretGPSLocation"));

        // 2. `max_edge = 64` downscales 100x50 -> 64x32 preserving 2:1 aspect ratio
        let clean_down = sanitize_image_bytes_in_memory(&with_meta, 64).unwrap();
        assert_eq!(clean_down.width, 64);
        assert_eq!(clean_down.height, 32);
    }

    #[test]
    fn cdr_extracts_static_first_frame_from_animated_gif() {
        use image::codecs::gif::GifEncoder;
        use image::Frame;

        let mut gif_bytes = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut gif_bytes);
            let f1 = ImageBuffer::from_pixel(16, 16, Rgba([255, 0, 0, 255]));
            let f2 = ImageBuffer::from_pixel(16, 16, Rgba([0, 255, 0, 255]));
            enc.encode_frame(Frame::new(f1)).unwrap();
            enc.encode_frame(Frame::new(f2)).unwrap();
        }

        let out = sanitize_image_bytes_in_memory(&gif_bytes, 384).unwrap();
        assert!(out.is_animated_source);
        assert_eq!(out.mime_type, "image/png");
        assert_eq!(out.width, 16);
        assert_eq!(out.height, 16);
    }

    #[test]
    fn cdr_rejects_oversized_dimensions_before_pixel_bomb() {
        // Craft a PNG header claiming 20,000 x 20,000 (400 MP > 50 MP cap)
        let mut fake_png = Vec::new();
        fake_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        fake_png.extend_from_slice(&13u32.to_be_bytes());
        fake_png.extend_from_slice(b"IHDR");
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&20_000u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&20_000u32.to_be_bytes());
        ihdr[8] = 8; // bit depth
        ihdr[9] = 6; // RGBA
        fake_png.extend_from_slice(&ihdr);
        let crc = crc32_ieee(b"IHDR", &ihdr);
        fake_png.extend_from_slice(&crc.to_be_bytes());

        assert!(sanitize_image_bytes_in_memory(&fake_png, 384).is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_job_object_creation_succeeds() {
        let _job = win_sandbox::create_worker_job_object().unwrap();
    }

    fn crc32_ieee(chunk_type: &[u8], data: &[u8]) -> u32 {
        let mut crc: u32 = 0xffff_ffff;
        for &b in chunk_type.iter().chain(data.iter()) {
            crc ^= u32::from(b);
            for _ in 0..8 {
                if (crc & 1) != 0 {
                    crc = (crc >> 1) ^ 0xedb8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }
}
