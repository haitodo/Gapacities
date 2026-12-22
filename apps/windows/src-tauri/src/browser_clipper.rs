//! Local-only Windows Browser Clipper IPC (Chrome / Edge MV3 Native Messaging ⇄ Named Pipe).
//!
//! Architecture:
//!   Chrome / Edge MV3 Extension (on-demand; zero background content scripts)
//!     ⇄ Native Messaging stdio (`gapacities.exe --native-host` or `chrome-extension://...`)
//!     ⇄ Windows Named Pipe (`\\.\pipe\gapacities.clipper.v1.<user_hash>`, current-user SID DACL + `PIPE_REJECT_REMOTE_CLIENTS`)
//!     ⇄ Running Gapacities Desktop Runtime ⇄ Encrypted SQLite3MC Vault + Sandboxed CDR Pipeline

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::{Emitter, Manager};
use zeroize::Zeroizing;

use crate::commands::{self, VaultRuntime};
use crate::db::{local_today_ymd, new_id};
use crate::diagnostics;
use crate::error::{AppError, AppResult};
use crate::image_sanitizer::ScopedSanitizerPool;
use crate::models::*;
use crate::security;
use crate::weblink;
use crate::win_fs::{self, OriginZone};

pub const NATIVE_HOST_NAME: &str = "io.gapacities.clipper";
pub const PROTOCOL_VERSION: u32 = 1;

const MAX_INCOMING_FRAME_BYTES: usize = 20 * 1024 * 1024; // 20 MiB (Extension -> Host)
const MAX_OUTGOING_FRAME_BYTES: usize = 920 * 1024; // < 1 MiB Chrome Native Messaging Host -> Extension cap
const MAX_CLIP_IMAGE_BYTES: usize = 12 * 1024 * 1024; // 12 MiB cap for browser-transferred images
const MAX_FAVICON_DATA_URL_LEN: usize = 140 * 1024;

/// Returns true when `gapacities.exe` was invoked by Chrome/Edge Native Messaging or with `--native-host`.
pub fn should_run_as_native_host() -> bool {
    std::env::args().skip(1).any(|arg| {
        arg == "--native-host"
            || arg.starts_with("chrome-extension://")
            || arg.starts_with("extension://")
    })
}

/// Deterministic per-Windows-user Named Pipe path.
pub fn pipe_name() -> String {
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "local".to_string())
        .to_ascii_lowercase();
    let domain = std::env::var("USERDOMAIN")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(b"gapacities.clipper.pipe.v1:");
    hasher.update(domain.as_bytes());
    hasher.update(b"\\");
    hasher.update(user.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    format!(r"\\.\pipe\gapacities.clipper.v1.{hex}")
}

pub fn native_manifest_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir
        .join("native-messaging")
        .join(format!("{NATIVE_HOST_NAME}.json"))
}

// ============================================================================
// Length-Prefixed Framing (Chrome Native Messaging & Named Pipe Wire Format)
// ============================================================================

fn read_frame<R: Read>(reader: &mut R, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid frame length: {len}"),
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(Some(payload))
}

fn write_frame<W: Write>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Frame exceeds u32"))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(payload)?;
    writer.flush()
}

// ============================================================================
// Wire Protocol DTOs
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ClipperRequest {
    Ping,
    LaunchApp,
    FocusApp,
    GetPageContext {
        #[serde(default, rename = "spaceId")]
        space_id: Option<String>,
        url: String,
    },
    SearchLinkTargets {
        #[serde(rename = "spaceId")]
        space_id: String,
        query: String,
    },
    CreateTag {
        #[serde(rename = "spaceId")]
        space_id: String,
        name: String,
        #[serde(default)]
        color: Option<String>,
    },
    SaveWeblink(SaveWeblinkPayload),
    SaveHighlight(SaveHighlightPayload),
    SaveImageClip(SaveImageClipPayload),
    DeleteObject {
        #[serde(rename = "objectId")]
        object_id: String,
    },
    OpenInApp {
        #[serde(default, rename = "spaceId")]
        space_id: Option<String>,
        #[serde(default, rename = "objectId")]
        object_id: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum CoverChoice {
    Keep,
    None,
    Url { url: String },
    Base64 { data: String, filename: Option<String> },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveWeblinkPayload {
    space_id: String,
    #[serde(default)]
    existing_object_id: Option<String>,
    url: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    site_name: String,
    #[serde(default)]
    read_status: Option<String>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    tag_ids: Vec<String>,
    #[serde(default)]
    collection_ids: Vec<String>,
    #[serde(default)]
    related_object_ids: Vec<String>,
    #[serde(default)]
    link_to_today_daily: bool,
    #[serde(default)]
    cover_choice: Option<CoverChoice>,
    #[serde(default)]
    favicon_url: Option<String>,
    #[serde(default)]
    favicon_data_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveHighlightPayload {
    space_id: String,
    url: String,
    page_title: String,
    #[serde(default)]
    site_name: String,
    #[serde(default)]
    favicon_url: Option<String>,
    #[serde(default)]
    favicon_data_url: Option<String>,
    #[serde(default)]
    cover_image_url: Option<String>,
    #[serde(default)]
    existing_weblink_id: Option<String>,
    quote_text: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    highlight_color: Option<String>,
    #[serde(default)]
    tag_ids: Vec<String>,
    #[serde(default)]
    collection_ids: Vec<String>,
    #[serde(default)]
    related_object_ids: Vec<String>,
    #[serde(default)]
    link_to_today_daily: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveImageClipPayload {
    space_id: String,
    url: String,
    page_title: String,
    #[serde(default)]
    site_name: String,
    #[serde(default)]
    favicon_url: Option<String>,
    #[serde(default)]
    favicon_data_url: Option<String>,
    #[serde(default)]
    existing_weblink_id: Option<String>,
    image_source: CoverChoice,
    #[serde(default)]
    title: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    tag_ids: Vec<String>,
    #[serde(default)]
    collection_ids: Vec<String>,
    #[serde(default)]
    related_object_ids: Vec<String>,
    #[serde(default)]
    link_to_today_daily: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipperResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
}

impl ClipperResponse {
    fn ok(data: Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
            error_code: None,
        }
    }

    fn err(code: &str, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(message.into()),
            error_code: Some(code.to_string()),
        }
    }

    fn from_app_error(err: AppError) -> Self {
        let code = match &err {
            AppError::VaultLocked => "VAULT_LOCKED",
            AppError::NotFound(_) => "NOT_FOUND",
            AppError::Validation(_) => "VALIDATION",
            AppError::Conflict(_) => "CONFLICT",
            _ => "INTERNAL",
        };
        Self::err(code, err.to_string())
    }
}

// ============================================================================
// Pure Helpers (Plain Text Rich AST, Favicon Validation, Highlight Title)
// ============================================================================

/// Builds a ProseMirror-verified plain text inline AST (`text` + `hard_break` only)
/// so clipped quote text containing `**`, `#tag`, `@[[...]]`, or URLs is preserved literally
/// while remaining a normal editable `quote` block.
pub fn build_literal_rich_ast(raw: &str) -> Value {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut nodes: Vec<Value> = Vec::new();
    let lines: Vec<&str> = normalized.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        if !line.is_empty() {
            nodes.push(json!({ "type": "text", "text": *line }));
        }
        if idx + 1 < lines.len() {
            nodes.push(json!({ "type": "hard_break" }));
        }
    }
    Value::Array(nodes)
}

pub fn derive_highlight_title(quote_text: &str) -> String {
    let collapsed: String = quote_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return "Highlight".to_string();
    }
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(48).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn sanitize_favicon_data_url(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() || s.len() > MAX_FAVICON_DATA_URL_LEN {
        return None;
    }
    let allowed_prefix = s.starts_with("data:image/png;base64,")
        || s.starts_with("data:image/jpeg;base64,")
        || s.starts_with("data:image/webp;base64,")
        || s.starts_with("data:image/gif;base64,")
        || s.starts_with("data:image/x-icon;base64,")
        || s.starts_with("data:image/vnd.microsoft.icon;base64,");
    if !allowed_prefix {
        return None;
    }
    Some(s.to_string())
}

fn normalize_read_status(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("Reading") => "Reading",
        Some("Read") => "Read",
        _ => "Unread",
    }
}

fn normalize_highlight_color(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("Green") => "Green",
        Some("Blue") => "Blue",
        Some("Pink") => "Pink",
        Some("Gray") => "Gray",
        _ => "Yellow",
    }
}

fn format_file_size(bytes: i64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn extract_host_display(url_str: &str) -> String {
    weblink::normalize_http_url(url_str)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .map(|h| h.strip_prefix("www.").unwrap_or(&h).to_string())
        .unwrap_or_default()
}

fn read_ui_theme_string(app_data_dir: &Path) -> String {
    let path = app_data_dir.join("ui_theme.txt");
    match fs::read_to_string(path) {
        Ok(s) => match s.trim() {
            "light" | "light-dimmed" | "dark" | "dark-dimmed" => s.trim().to_string(),
            _ => "dark-dimmed".to_string(),
        },
        Err(_) => "dark-dimmed".to_string(),
    }
}

// ============================================================================
// Native Messaging Host Mode (`gapacities.exe --native-host`)
// ============================================================================

#[cfg(target_os = "windows")]
mod win_pipe {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, RawHandle};
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    const SDDL_REVISION_1: u32 = 1;
    // Owner-only DACL: grant GENERIC_ALL exclusively to the current Windows user SID (`OW`).
    const OWNER_ONLY_SDDL: &str = "D:(A;;GA;;;OW)";

    pub fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub enum ConnectResult {
        Connected(File),
        NotRunning,
        Error(io::Error),
    }

    pub fn connect_client(pipe: &str, busy_wait_ms: u32) -> ConnectResult {
        let wide = to_wide_null(pipe);
        for attempt in 0..4 {
            // Safety: `wide` is null-terminated UTF-16. Handle is validated before wrapping in `File`.
            let handle: HANDLE = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                // Safety: valid OS file handle exclusively owned by `File`.
                let file = unsafe { File::from_raw_handle(handle as RawHandle) };
                return ConnectResult::Connected(file);
            }
            let err = unsafe { GetLastError() };
            if err == ERROR_FILE_NOT_FOUND {
                return ConnectResult::NotRunning;
            }
            if err == ERROR_PIPE_BUSY && attempt < 3 {
                unsafe {
                    WaitNamedPipeW(wide.as_ptr(), busy_wait_ms);
                }
                continue;
            }
            return ConnectResult::Error(io::Error::from_raw_os_error(err as i32));
        }
        ConnectResult::Error(io::Error::new(
            io::ErrorKind::TimedOut,
            "Named pipe remained busy",
        ))
    }

    pub struct ServerPipeInstance {
        handle: HANDLE,
    }

    // Safety: Win32 pipe handle can be transferred cleanly to a dedicated worker thread.
    unsafe impl Send for ServerPipeInstance {}

    impl ServerPipeInstance {
        pub fn create(pipe: &str) -> io::Result<Self> {
            let wide_pipe = to_wide_null(pipe);
            let wide_sddl = to_wide_null(OWNER_ONLY_SDDL);
            let mut sd_ptr: *mut std::ffi::c_void = ptr::null_mut();

            // Safety: valid null-terminated SDDL string; freed immediately after `CreateNamedPipeW`.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide_sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd_ptr,
                    ptr::null_mut(),
                )
            };
            if ok == 0 || sd_ptr.is_null() {
                return Err(io::Error::last_os_error());
            }

            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd_ptr,
                bInheritHandle: 0,
            };

            let handle = unsafe {
                CreateNamedPipeW(
                    wide_pipe.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    8,
                    65536,
                    65536,
                    5000,
                    &sa,
                )
            };

            unsafe {
                LocalFree(sd_ptr);
            }

            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { handle })
        }

        pub fn accept(self) -> io::Result<File> {
            let connected = unsafe { ConnectNamedPipe(self.handle, ptr::null_mut()) };
            if connected == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_PIPE_CONNECTED {
                    unsafe {
                        CloseHandle(self.handle);
                    }
                    return Err(io::Error::from_raw_os_error(err as i32));
                }
            }
            let handle = self.handle;
            std::mem::forget(self);
            // Safety: connected pipe handle exclusively transferred into `File`.
            Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
        }
    }

    impl Drop for ServerPipeInstance {
        fn drop(&mut self) {
            if self.handle != INVALID_HANDLE_VALUE && !self.handle.is_null() {
                unsafe {
                    DisconnectNamedPipe(self.handle);
                    CloseHandle(self.handle);
                }
            }
        }
    }
}

pub fn run_native_host_stdio_loop() -> i32 {
    #[cfg(not(target_os = "windows"))]
    {
        return 1;
    }

    #[cfg(target_os = "windows")]
    {
        let mut stdin = io::stdin().lock();
        let mut stdout = io::stdout().lock();
        let pipe = pipe_name();

        loop {
            let req_bytes = match read_frame(&mut stdin, MAX_INCOMING_FRAME_BYTES) {
                Ok(Some(b)) => b,
                Ok(None) => return 0, // Clean EOF when browser closes native port
                Err(_) => return 1,
            };

            let op_name = serde_json::from_slice::<Value>(&req_bytes)
                .ok()
                .and_then(|v| v.get("op").and_then(|o| o.as_str()).map(String::from))
                .unwrap_or_default();

            let resp_bytes = if op_name == "launch_app" {
                handle_native_host_launch_app(&pipe)
            } else {
                relay_frame_to_pipe(&pipe, &req_bytes, &op_name)
            };

            let safe_resp = if resp_bytes.len() > MAX_OUTGOING_FRAME_BYTES {
                serde_json::to_vec(&ClipperResponse::err(
                    "RESPONSE_TOO_LARGE",
                    "応答サイズが上限を超えました。",
                ))
                .unwrap_or_else(|_| b"{\"ok\":false}".to_vec())
            } else {
                resp_bytes
            };

            if write_frame(&mut stdout, &safe_resp).is_err() {
                return 0;
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn relay_frame_to_pipe(pipe: &str, req_bytes: &[u8], op_name: &str) -> Vec<u8> {
    match win_pipe::connect_client(pipe, 3000) {
        win_pipe::ConnectResult::Connected(mut stream) => {
            if write_frame(&mut stream, req_bytes).is_err() {
                return serde_json::to_vec(&ClipperResponse::err(
                    "IPC_WRITE_FAILED",
                    "Gapacities 本体への送信に失敗しました。",
                ))
                .unwrap_or_default();
            }
            match read_frame(&mut stream, MAX_OUTGOING_FRAME_BYTES) {
                Ok(Some(resp)) => resp,
                _ => serde_json::to_vec(&ClipperResponse::err(
                    "IPC_READ_FAILED",
                    "Gapacities 本体からの応答を受信できませんでした。",
                ))
                .unwrap_or_default(),
            }
        }
        win_pipe::ConnectResult::NotRunning => {
            if op_name == "ping" {
                serde_json::to_vec(&ClipperResponse::ok(json!({
                    "running": false,
                    "locked": false,
                    "recoveryMode": false,
                    "protocolVersion": PROTOCOL_VERSION,
                })))
                .unwrap_or_default()
            } else {
                serde_json::to_vec(&ClipperResponse::err(
                    "APP_NOT_RUNNING",
                    "Gapacities 本体が起動していません。",
                ))
                .unwrap_or_default()
            }
        }
        win_pipe::ConnectResult::Error(e) => serde_json::to_vec(&ClipperResponse::err(
            "IPC_ERROR",
            format!("ローカル接続に失敗しました: {e}"),
        ))
        .unwrap_or_default(),
    }
}

#[cfg(target_os = "windows")]
fn handle_native_host_launch_app(pipe: &str) -> Vec<u8> {
    let ping_req = br#"{"op":"ping"}"#;
    if let win_pipe::ConnectResult::Connected(mut stream) = win_pipe::connect_client(pipe, 1000)
        && write_frame(&mut stream, ping_req).is_ok()
        && let Ok(Some(resp)) = read_frame(&mut stream, MAX_OUTGOING_FRAME_BYTES)
    {
        return resp;
    }

    let Ok(exe) = std::env::current_exe() else {
        return serde_json::to_vec(&ClipperResponse::err(
            "LAUNCH_FAILED",
            "Gapacities 実行ファイルのパスを取得できませんでした。",
        ))
        .unwrap_or_default();
    };

    if let Err(e) = std::process::Command::new(&exe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        return serde_json::to_vec(&ClipperResponse::err(
            "LAUNCH_FAILED",
            format!("Gapacities の起動に失敗しました: {e}"),
        ))
        .unwrap_or_default();
    }

    // Poll up to 10 seconds for the pipe server to come online
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(200));
        if let win_pipe::ConnectResult::Connected(mut stream) = win_pipe::connect_client(pipe, 500)
            && write_frame(&mut stream, ping_req).is_ok()
            && let Ok(Some(resp)) = read_frame(&mut stream, MAX_OUTGOING_FRAME_BYTES)
        {
            return resp;
        }
    }

    serde_json::to_vec(&ClipperResponse::err(
        "LAUNCH_TIMEOUT",
        "Gapacities の起動に時間がかかっています。数秒後にもう一度お試しください。",
    ))
    .unwrap_or_default()
}

// ============================================================================
// Named Pipe Server inside Running Gapacities Desktop App
// ============================================================================

#[derive(Clone)]
pub struct ClipperServerContext {
    pub app: tauri::AppHandle,
    pub app_data_dir: PathBuf,
    pub inner: Arc<Mutex<Option<VaultRuntime>>>,
    pub sanitizer_pool: Arc<ScopedSanitizerPool>,
    pub active_ingest_count: Arc<AtomicUsize>,
    pub init_gate: Arc<(Mutex<commands::RuntimeInitState>, std::sync::Condvar)>,
}

pub fn start_pipe_server(ctx: ClipperServerContext) {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = ctx;
    }

    #[cfg(target_os = "windows")]
    {
        std::thread::spawn(move || {
            let pipe = pipe_name();
            diagnostics::log_event("INFO", "clipper", "Starting local Browser Clipper named pipe server");
            loop {
                let server = match win_pipe::ServerPipeInstance::create(&pipe) {
                    Ok(s) => s,
                    Err(e) => {
                        diagnostics::log_event(
                            "ERROR",
                            "clipper",
                            &format!("Named pipe creation failed: {e}"),
                        );
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                };
                match server.accept() {
                    Ok(mut stream) => {
                        let req_ctx = ctx.clone();
                        std::thread::spawn(move || {
                            let req_bytes = match read_frame(&mut stream, MAX_INCOMING_FRAME_BYTES) {
                                Ok(Some(b)) => b,
                                _ => return,
                            };
                            let resp = tauri::async_runtime::block_on(
                                handle_clipper_raw_request(req_ctx, req_bytes),
                            );
                            let resp_bytes = serde_json::to_vec(&resp).unwrap_or_else(|_| {
                                br#"{"ok":false,"errorCode":"SERIALIZE","error":"Response serialization failed"}"#.to_vec()
                            });
                            let _ = write_frame(&mut stream, &resp_bytes);
                        });
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        });
    }
}

async fn handle_clipper_raw_request(
    ctx: ClipperServerContext,
    raw_bytes: Vec<u8>,
) -> ClipperResponse {
    let req: ClipperRequest = match serde_json::from_slice(&raw_bytes) {
        Ok(r) => r,
        Err(e) => {
            return ClipperResponse::err("BAD_REQUEST", format!("不正なリクエスト形式です: {e}"));
        }
    };

    if let Err(e) = commands::wait_for_runtime_init(&ctx.init_gate) {
        return ClipperResponse::from_app_error(e);
    }

    match handle_clipper_request(&ctx, req).await {
        Ok(data) => ClipperResponse::ok(data),
        Err(e) => ClipperResponse::from_app_error(e),
    }
}

fn focus_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

async fn handle_clipper_request(
    ctx: &ClipperServerContext,
    req: ClipperRequest,
) -> AppResult<Value> {
    match req {
        ClipperRequest::Ping | ClipperRequest::LaunchApp => {
            let theme = read_ui_theme_string(&ctx.app_data_dir);
            let guard = ctx
                .inner
                .lock()
                .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
            let Some(rt) = guard.as_ref() else {
                return Ok(json!({
                    "running": true,
                    "locked": true,
                    "recoveryMode": false,
                    "theme": theme,
                    "language": "ja",
                    "protocolVersion": PROTOCOL_VERSION,
                }));
            };
            let locked = rt.crypto.is_locked();
            let recovery = rt.recovery_error.is_some();
            let (active_space_id, language) = if !locked && !recovery && let Some(db) = rt.db.as_ref() {
                let sid = db.get_persisted_active_space_id().ok().flatten();
                let lang = db
                    .conn
                    .prepare_cached("SELECT value_json FROM app_settings WHERE key = 'language'")
                    .ok()
                    .and_then(|mut s| s.query_row([], |r| r.get::<_, String>(0)).ok())
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_else(|| "ja".to_string());
                (sid, lang)
            } else {
                (None, "ja".to_string())
            };
            Ok(json!({
                "running": true,
                "locked": locked,
                "recoveryMode": recovery,
                "activeSpaceId": active_space_id,
                "theme": theme,
                "language": language,
                "protocolVersion": PROTOCOL_VERSION,
            }))
        }

        ClipperRequest::FocusApp => {
            focus_main_window(&ctx.app);
            Ok(json!({ "focused": true }))
        }

        ClipperRequest::OpenInApp { space_id, object_id } => {
            focus_main_window(&ctx.app);
            if let Some(oid) = object_id.filter(|s| !s.trim().is_empty()) {
                let _ = ctx.app.emit(
                    "clipper:open-object",
                    json!({
                        "spaceId": space_id,
                        "objectId": oid,
                    }),
                );
            }
            Ok(json!({ "opened": true }))
        }

        ClipperRequest::GetPageContext { space_id, url } => {
            let theme = read_ui_theme_string(&ctx.app_data_dir);
            let mut guard = ctx
                .inner
                .lock()
                .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
            let rt = guard
                .as_mut()
                .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
            if rt.crypto.is_locked() {
                return Err(AppError::VaultLocked);
            }
            let dek_owned = rt.crypto.conf_key_clone();
            let dek = dek_owned.as_deref();
            let db = rt.db()?;
            let spaces = db.list_spaces()?;
            if spaces.is_empty() {
                return Err(AppError::NotFound("space".into()));
            }
            let target_space_id = space_id
                .filter(|sid| spaces.iter().any(|s| s.id == *sid))
                .or_else(|| db.get_persisted_active_space_id().ok().flatten())
                .filter(|sid| spaces.iter().any(|s| s.id == *sid))
                .unwrap_or_else(|| spaces[0].id.clone());

            let boot = db.get_bootstrap(Some(&target_space_id), dek)?;
            let language = boot
                .app_settings
                .get("language")
                .and_then(|v| v.as_str())
                .unwrap_or("ja")
                .to_string();

            let existing_weblinks = db.find_weblinks_by_url(&target_space_id, &url, dek)?;
            let existing_highlights: Vec<Value> = if let Some(first) = existing_weblinks.first() {
                db.list_source_children(&first.id, dek)?
                    .into_iter()
                    .take(30)
                    .map(|h| {
                        let color = h
                            .properties
                            .get("highlightColor")
                            .and_then(|v| v.as_str())
                            .map(String::from);
                        json!({
                            "id": h.id,
                            "typeSlug": h.type_slug,
                            "title": h.title,
                            "excerpt": h.excerpt,
                            "highlightColor": color,
                            "createdAt": h.created_at,
                        })
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let compact_weblinks: Vec<Value> = existing_weblinks
                .iter()
                .enumerate()
                .map(|(idx, w)| {
                    let read_status = w
                        .properties
                        .get("readStatus")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unread");
                    let source = w
                        .properties
                        .get("source")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let w_url = w
                        .properties
                        .get("url")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let related_ids: Vec<String> = w
                        .properties
                        .get("relatedObjectIds")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(String::from))
                                .collect()
                        })
                        .unwrap_or_default();
                    let favicon = if idx == 0 {
                        w.properties
                            .get("faviconDataUrl")
                            .and_then(|v| v.as_str())
                            .filter(|s| s.len() <= MAX_FAVICON_DATA_URL_LEN)
                            .map(String::from)
                    } else {
                        None
                    };
                    json!({
                        "id": w.id,
                        "title": w.title,
                        "subtitle": w.subtitle,
                        "url": w_url,
                        "source": source,
                        "readStatus": read_status,
                        "pinned": w.pinned,
                        "hasCover": w.cover_media_id.is_some(),
                        "tagIds": w.tag_ids,
                        "collectionIds": w.collection_ids,
                        "relatedObjectIds": related_ids,
                        "faviconDataUrl": favicon,
                        "createdAt": w.created_at,
                        "updatedAt": w.updated_at,
                    })
                })
                .collect();

            // Resolve display titles for any existing related objects on the primary Weblink
            let mut related_objects_meta: Vec<Value> = Vec::new();
            if let Some(first) = existing_weblinks.first()
                && let Some(arr) = first
                    .properties
                    .get("relatedObjectIds")
                    .and_then(|v| v.as_array())
            {
                for rid in arr.iter().filter_map(|x| x.as_str()) {
                    if let Ok(summary) = db.get_object_summary(rid, dek)
                        && !summary.is_deleted
                    {
                        related_objects_meta.push(json!({
                            "id": summary.id,
                            "title": summary.title,
                            "typeSlug": summary.type_slug,
                            "typeName": summary.type_name,
                            "typeIcon": summary.type_icon,
                            "typeColor": summary.type_color,
                        }));
                    }
                }
            }

            let weblink_type_id = boot
                .object_types
                .iter()
                .find(|ot| ot.slug == "weblink")
                .map(|ot| ot.id.as_str());
            let highlight_type_id = boot
                .object_types
                .iter()
                .find(|ot| ot.slug == "highlight")
                .map(|ot| ot.id.as_str());
            let file_type_id = boot
                .object_types
                .iter()
                .find(|ot| ot.slug == "file")
                .map(|ot| ot.id.as_str());

            let collections: Vec<Value> = boot
                .collections
                .iter()
                .map(|c| {
                    let scope = match c.type_id.as_deref() {
                        None => "all",
                        tid if tid == weblink_type_id => "weblink",
                        tid if tid == highlight_type_id => "highlight",
                        tid if tid == file_type_id => "file",
                        _ => "other",
                    };
                    json!({
                        "id": c.id,
                        "name": c.name,
                        "icon": c.icon,
                        "color": c.color,
                        "scope": scope,
                        "objectCount": c.object_count,
                    })
                })
                .filter(|v| v["scope"] != "other")
                .collect();

            let mut sorted_tags = boot.tags.clone();
            sorted_tags.sort_by(|a, b| {
                b.pinned
                    .cmp(&a.pinned)
                    .then_with(|| b.object_count.cmp(&a.object_count))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            let tags: Vec<Value> = sorted_tags
                .into_iter()
                .map(|tg| {
                    json!({
                        "id": tg.id,
                        "name": tg.name,
                        "color": tg.color,
                        "pinned": tg.pinned,
                        "objectCount": tg.object_count,
                    })
                })
                .collect();

            let recent_objects: Vec<Value> = boot
                .recent_objects
                .into_iter()
                .filter(|o| !o.is_confidential && o.type_slug != "highlight")
                .take(12)
                .map(|o| {
                    json!({
                        "id": o.id,
                        "title": o.title,
                        "typeSlug": o.type_slug,
                        "typeName": o.type_name,
                        "typeIcon": o.type_icon,
                        "typeColor": o.type_color,
                    })
                })
                .collect();

            Ok(json!({
                "theme": theme,
                "language": language,
                "todayDailyDate": local_today_ymd(),
                "activeSpaceId": target_space_id,
                "spaces": spaces.into_iter().map(|s| json!({
                    "id": s.id,
                    "name": s.name,
                    "icon": s.icon,
                    "color": s.color,
                })).collect::<Vec<_>>(),
                "collections": collections,
                "tags": tags,
                "existingWeblinks": compact_weblinks,
                "existingHighlights": existing_highlights,
                "relatedObjectsMeta": related_objects_meta,
                "recentObjects": recent_objects,
            }))
        }

        ClipperRequest::SearchLinkTargets { space_id, query } => {
            let mut guard = ctx
                .inner
                .lock()
                .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
            let rt = guard
                .as_mut()
                .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
            if rt.crypto.is_locked() {
                return Err(AppError::VaultLocked);
            }
            let dek_owned = rt.crypto.conf_key_clone();
            let dek = dek_owned.as_deref();
            let db = rt.db()?;
            let trimmed = query.trim();
            if trimmed.is_empty() {
                let recent = db.list_objects(
                    ListObjectsFilter {
                        space_id,
                        type_id: None,
                        tag_id: None,
                        collection_id: None,
                        search: None,
                        pinned_only: None,
                        confidential_only: None,
                        include_deleted: Some(false),
                        sort_by: Some("updated_at".into()),
                        sort_dir: Some("desc".into()),
                        limit: Some(15),
                        offset: Some(0),
                    },
                    dek,
                )?;
                let items: Vec<Value> = recent
                    .into_iter()
                    .filter(|o| !o.is_confidential && o.type_slug != "highlight")
                    .take(12)
                    .map(|o| {
                        json!({
                            "id": o.id,
                            "title": o.title,
                            "typeSlug": o.type_slug,
                            "typeName": o.type_name,
                            "typeIcon": o.type_icon,
                            "typeColor": o.type_color,
                        })
                    })
                    .collect();
                return Ok(json!({ "items": items }));
            }

            let hits = db.search_objects(&space_id, trimmed, 15, dek)?;
            let items: Vec<Value> = hits
                .into_iter()
                .take(12)
                .map(|h| {
                    json!({
                        "id": h.object_id,
                        "title": h.title,
                        "typeName": h.type_name,
                        "typeIcon": h.type_icon,
                        "typeColor": h.type_color,
                    })
                })
                .collect();
            Ok(json!({ "items": items }))
        }

        ClipperRequest::CreateTag {
            space_id,
            name,
            color,
        } => {
            let clean = name.trim().trim_start_matches('#').trim().to_string();
            if clean.is_empty() {
                return Err(AppError::Validation("タグ名を入力してください。".into()));
            }
            let mut guard = ctx
                .inner
                .lock()
                .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
            let rt = guard
                .as_mut()
                .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
            let db = rt.db_mut()?;
            // Return existing tag if case-insensitive match already exists
            let existing: Option<(String, String, String, bool)> = db
                .conn
                .prepare_cached(
                    "SELECT id, name, color, pinned FROM tags WHERE space_id = ?1 AND name = ?2 COLLATE NOCASE LIMIT 1",
                )?
                .query_row(params![&space_id, &clean], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)? != 0,
                    ))
                })
                .optional()?;
            if let Some((id, name, col, pinned)) = existing {
                return Ok(json!({
                    "id": id,
                    "name": name,
                    "color": col,
                    "pinned": pinned,
                    "created": false,
                }));
            }
            let tag_color = color
                .filter(|c| security::validate_color(c).is_ok())
                .unwrap_or_else(|| "#6366F1".to_string());
            let created = db.create_tag(CreateTagInput {
                space_id: space_id.clone(),
                name: clean,
                color: tag_color,
                description: String::new(),
                pinned: Some(false),
            })?;
            let _ = ctx.app.emit(
                "clipper:changed",
                json!({ "spaceId": space_id, "kind": "tag" }),
            );
            Ok(json!({
                "id": created.id,
                "name": created.name,
                "color": created.color,
                "pinned": created.pinned,
                "created": true,
            }))
        }

        ClipperRequest::SaveWeblink(payload) => handle_save_weblink(ctx, payload).await,
        ClipperRequest::SaveHighlight(payload) => handle_save_highlight(ctx, payload).await,
        ClipperRequest::SaveImageClip(payload) => handle_save_image_clip(ctx, payload).await,

        ClipperRequest::DeleteObject { object_id } => {
            let space_id = {
                let mut guard = ctx
                    .inner
                    .lock()
                    .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
                let rt = guard
                    .as_mut()
                    .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
                let db = rt.db_mut()?;
                let sid: String = db
                    .conn
                    .prepare_cached("SELECT space_id FROM objects WHERE id = ?1")?
                    .query_row(params![&object_id], |r| r.get(0))
                    .optional()?
                    .ok_or_else(|| AppError::NotFound("object".into()))?;
                db.soft_delete_object(&object_id)?;
                sid
            };
            let _ = ctx.app.emit(
                "clipper:changed",
                json!({ "spaceId": space_id, "objectId": object_id, "kind": "delete" }),
            );
            Ok(json!({ "deleted": true, "objectId": object_id }))
        }
    }
}

/// Fetches (SSRF-hardened) or decodes an image from browser clipper input, then runs it through
/// Gapacities' sandboxed Safe-Rust CDR worker before returning clean PNG bytes.
async fn acquire_and_sanitize_clip_image(
    ctx: &ClipperServerContext,
    space_id: &str,
    choice: &CoverChoice,
) -> AppResult<Option<(Vec<u8>, String)>> {
    let (raw_bytes, base_filename) = match choice {
        CoverChoice::Keep | CoverChoice::None => return Ok(None),
        CoverChoice::Url { url } => {
            let bytes = weblink::download_public_image_bytes(url).await?;
            (bytes, "weblink_cover.png".to_string())
        }
        CoverChoice::Base64 { data, filename } => {
            let trimmed = data.trim();
            let b64_body = trimmed
                .split_once(";base64,")
                .map(|(_, b)| b)
                .unwrap_or(trimmed);
            let max_b64 = (MAX_CLIP_IMAGE_BYTES / 3 + 2) * 4 + 64;
            if b64_body.len() > max_b64 {
                return Err(AppError::Validation(
                    "画像サイズが上限（12 MiB）を超えています。".into(),
                ));
            }
            let decoded = B64
                .decode(b64_body)
                .map_err(|_| AppError::Validation("画像データのデコードに失敗しました。".into()))?;
            if decoded.is_empty() || decoded.len() > MAX_CLIP_IMAGE_BYTES {
                return Err(AppError::Validation(
                    "画像サイズが上限（12 MiB）を超えているか空です。".into(),
                ));
            }
            let name = filename
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(win_fs::normalize_imported_display_name)
                .map(|n| {
                    if n.to_ascii_lowercase().ends_with(".png") {
                        n
                    } else {
                        format!("{n}.png")
                    }
                })
                .unwrap_or_else(|| {
                    format!(
                        "web_clip_{}.png",
                        chrono::Local::now().format("%Y%m%d_%H%M%S")
                    )
                });
            (decoded, name)
        }
    };

    let (epoch_arc, expected_epoch) = {
        let guard = ctx
            .inner
            .lock()
            .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
        let rt = guard
            .as_ref()
            .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
        if rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        (
            Arc::clone(&rt.crypto.session_epoch),
            rt.crypto.current_epoch(),
        )
    };

    let san = Arc::clone(&ctx.sanitizer_pool);
    let sid = space_id.to_string();
    let raw_zero = Zeroizing::new(raw_bytes);
    let clean_png = tauri::async_runtime::spawn_blocking(move || {
        let sanitized = san.sanitize_scoped(&epoch_arc, expected_epoch, &sid, 0, &raw_zero, 4096)?;
        Ok::<Vec<u8>, AppError>(sanitized.bytes)
    })
    .await
    .map_err(|e| AppError::Io(format!("CDR task join failed: {e}")))??;

    Ok(Some((clean_png, base_filename)))
}

async fn resolve_favicon_best_effort(
    favicon_data_url: Option<&str>,
    favicon_url: Option<&str>,
) -> Option<String> {
    if let Some(valid) = sanitize_favicon_data_url(favicon_data_url) {
        return Some(valid);
    }
    if let Some(url) = favicon_url.map(str::trim).filter(|s| !s.is_empty()) {
        return weblink::download_public_favicon_data_url(url).await;
    }
    None
}

fn merge_related_ids_with_daily(
    db: &mut crate::db::Database,
    space_id: &str,
    base_ids: Vec<String>,
    link_to_today_daily: bool,
    dek: Option<&[u8; 32]>,
) -> AppResult<Vec<String>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in base_ids {
        let t = id.trim();
        if !t.is_empty() && seen.insert(t.to_string()) {
            out.push(t.to_string());
        }
    }
    if link_to_today_daily {
        let today = local_today_ymd();
        let daily = db.get_or_create_daily_note(space_id, &today, dek)?;
        if seen.insert(daily.object.id.clone()) {
            out.push(daily.object.id);
        }
    }
    Ok(out)
}

async fn handle_save_weblink(
    ctx: &ClipperServerContext,
    payload: SaveWeblinkPayload,
) -> AppResult<Value> {
    let parsed_url = weblink::normalize_http_url(&payload.url)?;
    let normalized_url = parsed_url.to_string();
    let site_name = if payload.site_name.trim().is_empty() {
        extract_host_display(&normalized_url)
    } else {
        payload.site_name.trim().chars().take(120).collect()
    };
    let final_title: String = {
        let t = payload.title.trim();
        if t.is_empty() {
            site_name.clone()
        } else {
            t.chars().take(240).collect()
        }
    };
    let final_desc: String = payload.description.trim().chars().take(500).collect();
    let read_status = normalize_read_status(payload.read_status.as_deref());

    // Acquire & sanitize cover image + favicon outside the DB mutex
    ctx.active_ingest_count.fetch_add(1, Ordering::SeqCst);
    let cover_sanitized = match payload.cover_choice.as_ref() {
        Some(choice @ (CoverChoice::Url { .. } | CoverChoice::Base64 { .. })) => {
            // Non-fatal if cover download/sanitize fails
            acquire_and_sanitize_clip_image(ctx, &payload.space_id, choice)
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    let favicon_resolved = resolve_favicon_best_effort(
        payload.favicon_data_url.as_deref(),
        payload.favicon_url.as_deref(),
    )
    .await;
    ctx.active_ingest_count.fetch_sub(1, Ordering::SeqCst);

    let clear_cover = matches!(payload.cover_choice, Some(CoverChoice::None));
    let space_id = payload.space_id.clone();

    let (saved_detail, is_update) = {
        let mut guard = ctx
            .inner
            .lock()
            .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
        let rt = guard
            .as_mut()
            .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
        if rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        let dek_owned = rt.crypto.conf_key_clone();
        let dek = dek_owned.as_deref();
        let db = rt.db_mut()?;

        let stored_cover_id = if let Some((png_bytes, fname)) = cover_sanitized {
            db.store_image_asset_with_protection(
                &space_id,
                false,
                &fname,
                &png_bytes,
                OriginZone::Internet,
            )
            .ok()
            .map(|a| a.id)
        } else {
            None
        };

        let related_ids = merge_related_ids_with_daily(
            db,
            &space_id,
            payload.related_object_ids,
            payload.link_to_today_daily,
            dek,
        )?;

        // Update existing Weblink when explicitly targeted
        if let Some(existing_id) = payload
            .existing_object_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let existing = db.get_object_summary(existing_id, dek)?;
            if existing.space_id != space_id || existing.is_deleted || existing.is_confidential {
                return Err(AppError::NotFound("weblink".into()));
            }
            let mut props_map = existing.properties.as_object().cloned().unwrap_or_default();
            props_map.insert("url".into(), Value::String(normalized_url.clone()));
            props_map.insert("source".into(), Value::String(site_name.clone()));
            props_map.insert("readStatus".into(), Value::String(read_status.into()));
            if let Some(fav) = favicon_resolved {
                props_map.insert("faviconDataUrl".into(), Value::String(fav));
            }
            if related_ids.is_empty() {
                props_map.remove("relatedObjectIds");
            } else {
                props_map.insert("relatedObjectIds".into(), json!(related_ids));
            }
            let cover_patch = if let Some(new_cid) = stored_cover_id {
                Some(Some(new_cid))
            } else if clear_cover {
                Some(None)
            } else {
                None
            };
            let detail = db.update_object_meta(
                UpdateObjectMetaInput {
                    id: existing.id,
                    expected_revision: None,
                    type_id: None,
                    title: Some(final_title),
                    subtitle: Some(final_desc),
                    icon: None,
                    cover_color: None,
                    cover_media_id: cover_patch,
                    wide_mode: None,
                    properties: Some(Value::Object(props_map)),
                    pinned: Some(payload.pinned),
                    tag_ids: Some(payload.tag_ids),
                    collection_ids: Some(payload.collection_ids),
                },
                dek,
            )?;
            (detail, true)
        } else {
            let weblink_type_id = db.ensure_type_id_by_slug(&space_id, "weblink")?;
            let mut props_map = serde_json::Map::new();
            props_map.insert("url".into(), Value::String(normalized_url.clone()));
            props_map.insert("source".into(), Value::String(site_name.clone()));
            props_map.insert("readStatus".into(), Value::String(read_status.into()));
            if let Some(fav) = favicon_resolved {
                props_map.insert("faviconDataUrl".into(), Value::String(fav));
            }
            if !related_ids.is_empty() {
                props_map.insert("relatedObjectIds".into(), json!(related_ids));
            }
            let detail = db.create_object_with_initial_state(
                CreateObjectInput {
                    space_id: space_id.clone(),
                    type_id: weblink_type_id,
                    title: final_title,
                    subtitle: if final_desc.is_empty() {
                        None
                    } else {
                        Some(final_desc)
                    },
                    icon: Some("globe".into()),
                    cover_color: None,
                    cover_media_id: stored_cover_id,
                    daily_date: None,
                    properties: Some(Value::Object(props_map)),
                    tag_ids: Some(payload.tag_ids),
                    collection_ids: Some(payload.collection_ids),
                    initial_blocks: Some(vec![BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: String::new(),
                        props: json!({}),
                    }]),
                },
                false,
                true,
                false,
                payload.pinned,
                dek,
            )?;
            (detail, false)
        }
    };

    let _ = ctx.app.emit(
        "clipper:changed",
        json!({
            "spaceId": space_id,
            "objectId": saved_detail.object.id,
            "kind": if is_update { "weblink_updated" } else { "weblink_created" },
        }),
    );

    Ok(json!({
        "objectId": saved_detail.object.id,
        "spaceId": saved_detail.object.space_id,
        "title": saved_detail.object.title,
        "updated": is_update,
    }))
}

async fn handle_save_highlight(
    ctx: &ClipperServerContext,
    payload: SaveHighlightPayload,
) -> AppResult<Value> {
    let quote_trimmed = payload.quote_text.trim();
    if quote_trimmed.is_empty() {
        return Err(AppError::Validation("保存する選択文が空です。".into()));
    }
    security::validate_text_len(quote_trimmed, 45_000, "highlight quote")?;
    let note_trimmed = payload.note.trim();
    security::validate_text_len(note_trimmed, 20_000, "highlight note")?;

    let parsed_url = weblink::normalize_http_url(&payload.url)?;
    let normalized_url = parsed_url.to_string();
    let site_name = if payload.site_name.trim().is_empty() {
        extract_host_display(&normalized_url)
    } else {
        payload.site_name.trim().chars().take(120).collect()
    };
    let page_title: String = {
        let t = payload.page_title.trim();
        if t.is_empty() {
            site_name.clone()
        } else {
            t.chars().take(240).collect()
        }
    };
    let hl_color = normalize_highlight_color(payload.highlight_color.as_deref());
    let space_id = payload.space_id.clone();

    // Check whether source Weblink already exists before downloading optional cover image
    let existing_weblink_hint: Option<String> = {
        let mut guard = ctx
            .inner
            .lock()
            .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
        let rt = guard
            .as_mut()
            .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
        if rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        let dek_owned = rt.crypto.conf_key_clone();
        let dek = dek_owned.as_deref();
        let db = rt.db()?;
        if let Some(id) = payload
            .existing_weblink_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && db
                .get_object_summary(id, dek)
                .ok()
                .is_some_and(|o| o.space_id == space_id && !o.is_deleted && !o.is_confidential)
        {
            Some(id.to_string())
        } else {
            db.find_weblinks_by_url(&space_id, &normalized_url, dek)?
                .into_iter()
                .next()
                .map(|w| w.id)
        }
    };

    ctx.active_ingest_count.fetch_add(1, Ordering::SeqCst);
    let cover_sanitized = if existing_weblink_hint.is_none()
        && let Some(cover_url) = payload
            .cover_image_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        acquire_and_sanitize_clip_image(
            ctx,
            &space_id,
            &CoverChoice::Url {
                url: cover_url.to_string(),
            },
        )
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    let favicon_resolved = resolve_favicon_best_effort(
        payload.favicon_data_url.as_deref(),
        payload.favicon_url.as_deref(),
    )
    .await;
    ctx.active_ingest_count.fetch_sub(1, Ordering::SeqCst);

    let (highlight_detail, source_weblink_id, weblink_created) = {
        let mut guard = ctx
            .inner
            .lock()
            .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
        let rt = guard
            .as_mut()
            .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
        if rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        let dek_owned = rt.crypto.conf_key_clone();
        let dek = dek_owned.as_deref();
        let db = rt.db_mut()?;

        // 1. Resolve or auto-create source Weblink
        let (src_weblink_id, created_src) = if let Some(existing_id) = existing_weblink_hint
            .filter(|id| {
                db.get_object_summary(id, dek)
                    .ok()
                    .is_some_and(|o| o.space_id == space_id && !o.is_deleted && !o.is_confidential)
            }) {
            (existing_id, false)
        } else if let Some(found) = db
            .find_weblinks_by_url(&space_id, &normalized_url, dek)?
            .into_iter()
            .next()
        {
            (found.id, false)
        } else {
            let weblink_type_id = db.ensure_type_id_by_slug(&space_id, "weblink")?;
            let stored_cover_id = if let Some((png_bytes, fname)) = cover_sanitized {
                db.store_image_asset_with_protection(
                    &space_id,
                    false,
                    &fname,
                    &png_bytes,
                    OriginZone::Internet,
                )
                .ok()
                .map(|a| a.id)
            } else {
                None
            };
            let mut w_props = serde_json::Map::new();
            w_props.insert("url".into(), Value::String(normalized_url.clone()));
            w_props.insert("source".into(), Value::String(site_name.clone()));
            w_props.insert("readStatus".into(), Value::String("Unread".into()));
            if let Some(ref fav) = favicon_resolved {
                w_props.insert("faviconDataUrl".into(), Value::String(fav.clone()));
            }
            let created = db.create_object_with_options(
                CreateObjectInput {
                    space_id: space_id.clone(),
                    type_id: weblink_type_id,
                    title: page_title.clone(),
                    subtitle: None,
                    icon: Some("globe".into()),
                    cover_color: None,
                    cover_media_id: stored_cover_id,
                    daily_date: None,
                    properties: Some(Value::Object(w_props)),
                    tag_ids: Some(vec![]),
                    collection_ids: Some(vec![]),
                    initial_blocks: Some(vec![BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: String::new(),
                        props: json!({}),
                    }]),
                },
                false,
                true,
                dek,
            )?;
            (created.object.id, true)
        };

        // 2. Create first-class `Highlight` object linked to source Weblink + optional related notes
        let highlight_type_id = db.ensure_type_id_by_slug(&space_id, "highlight")?;
        let related_ids = merge_related_ids_with_daily(
            db,
            &space_id,
            payload.related_object_ids,
            payload.link_to_today_daily,
            dek,
        )?;

        let mut h_props = serde_json::Map::new();
        h_props.insert("sourceUrl".into(), Value::String(normalized_url.clone()));
        h_props.insert("sourceTitle".into(), Value::String(page_title.clone()));
        h_props.insert("highlightColor".into(), Value::String(hl_color.into()));
        h_props.insert("sourceObjectId".into(), Value::String(src_weblink_id.clone()));
        if let Some(ref fav) = favicon_resolved {
            h_props.insert("faviconDataUrl".into(), Value::String(fav.clone()));
        }
        if !related_ids.is_empty() {
            h_props.insert("relatedObjectIds".into(), json!(related_ids));
        }

        let normalized_quote = quote_trimmed.replace("\r\n", "\n").replace('\r', "\n");
        let mut blocks = vec![BlockInput {
            id: Some(format!("blk_{}", new_id().replace('-', ""))),
            sort_key: None,
            block_type: "quote".into(),
            content: normalized_quote.clone(),
            props: json!({
                "rich": build_literal_rich_ast(&normalized_quote),
                "clipOrigin": "browser",
            }),
        }];
        if !note_trimmed.is_empty() {
            blocks.push(BlockInput {
                id: Some(format!("blk_{}", new_id().replace('-', ""))),
                sort_key: None,
                block_type: "paragraph".into(),
                content: note_trimmed.to_string(),
                props: json!({}),
            });
        }

        let hl_title = derive_highlight_title(&normalized_quote);
        let detail = db.create_object_with_options(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: highlight_type_id,
                title: hl_title,
                subtitle: Some(format!("{page_title} · {site_name}")),
                icon: Some("quote".into()),
                cover_color: None,
                cover_media_id: None,
                daily_date: None,
                properties: Some(Value::Object(h_props)),
                tag_ids: Some(payload.tag_ids),
                collection_ids: Some(payload.collection_ids),
                initial_blocks: Some(blocks),
            },
            false,
            true,
            dek,
        )?;

        (detail, src_weblink_id, created_src)
    };

    let _ = ctx.app.emit(
        "clipper:changed",
        json!({
            "spaceId": space_id,
            "objectId": highlight_detail.object.id,
            "sourceObjectId": source_weblink_id,
            "kind": "highlight_created",
        }),
    );

    Ok(json!({
        "objectId": highlight_detail.object.id,
        "sourceWeblinkId": source_weblink_id,
        "weblinkCreated": weblink_created,
        "spaceId": highlight_detail.object.space_id,
        "title": highlight_detail.object.title,
    }))
}

async fn handle_save_image_clip(
    ctx: &ClipperServerContext,
    payload: SaveImageClipPayload,
) -> AppResult<Value> {
    let parsed_url = weblink::normalize_http_url(&payload.url)?;
    let normalized_url = parsed_url.to_string();
    let site_name = if payload.site_name.trim().is_empty() {
        extract_host_display(&normalized_url)
    } else {
        payload.site_name.trim().chars().take(120).collect()
    };
    let page_title: String = {
        let t = payload.page_title.trim();
        if t.is_empty() {
            site_name.clone()
        } else {
            t.chars().take(240).collect()
        }
    };
    let note_trimmed = payload.note.trim();
    security::validate_text_len(note_trimmed, 20_000, "image clip note")?;
    let space_id = payload.space_id.clone();

    ctx.active_ingest_count.fetch_add(1, Ordering::SeqCst);
    let sanitized_res = acquire_and_sanitize_clip_image(ctx, &space_id, &payload.image_source).await;
    let favicon_resolved = resolve_favicon_best_effort(
        payload.favicon_data_url.as_deref(),
        payload.favicon_url.as_deref(),
    )
    .await;
    ctx.active_ingest_count.fetch_sub(1, Ordering::SeqCst);

    let (clean_png, filename) = sanitized_res?.ok_or_else(|| {
        AppError::Validation("保存する画像データが指定されていません。".into())
    })?;

    let (file_detail, source_weblink_id) = {
        let mut guard = ctx
            .inner
            .lock()
            .map_err(|_| AppError::Io("Runtime mutex poisoned".into()))?;
        let rt = guard
            .as_mut()
            .ok_or_else(|| AppError::Io("Vault runtime not initialized".into()))?;
        if rt.crypto.is_locked() {
            return Err(AppError::VaultLocked);
        }
        let dek_owned = rt.crypto.conf_key_clone();
        let dek = dek_owned.as_deref();
        let db = rt.db_mut()?;

        // Store CDR-sanitized PNG in encrypted Blob Store v2
        let asset = db.store_image_asset_with_protection(
            &space_id,
            false,
            &filename,
            &clean_png,
            OriginZone::Internet,
        )?;

        // Resolve or auto-create source Weblink so the image clip always links back to its page
        let src_weblink_id = if let Some(eid) = payload
            .existing_weblink_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && db
                .get_object_summary(eid, dek)
                .ok()
                .is_some_and(|o| o.space_id == space_id && !o.is_deleted && !o.is_confidential)
        {
            eid.to_string()
        } else if let Some(found) = db
            .find_weblinks_by_url(&space_id, &normalized_url, dek)?
            .into_iter()
            .next()
        {
            found.id
        } else {
            let weblink_type_id = db.ensure_type_id_by_slug(&space_id, "weblink")?;
            let mut w_props = serde_json::Map::new();
            w_props.insert("url".into(), Value::String(normalized_url.clone()));
            w_props.insert("source".into(), Value::String(site_name.clone()));
            w_props.insert("readStatus".into(), Value::String("Unread".into()));
            if let Some(ref fav) = favicon_resolved {
                w_props.insert("faviconDataUrl".into(), Value::String(fav.clone()));
            }
            let created = db.create_object_with_options(
                CreateObjectInput {
                    space_id: space_id.clone(),
                    type_id: weblink_type_id,
                    title: page_title.clone(),
                    subtitle: None,
                    icon: Some("globe".into()),
                    cover_color: None,
                    cover_media_id: None,
                    daily_date: None,
                    properties: Some(Value::Object(w_props)),
                    tag_ids: Some(vec![]),
                    collection_ids: Some(vec![]),
                    initial_blocks: Some(vec![BlockInput {
                        id: None,
                        sort_key: None,
                        block_type: "paragraph".into(),
                        content: String::new(),
                        props: json!({}),
                    }]),
                },
                false,
                true,
                dek,
            )?;
            created.object.id
        };

        let file_type_id = db.ensure_type_id_by_slug(&space_id, "file")?;
        let related_ids = merge_related_ids_with_daily(
            db,
            &space_id,
            payload.related_object_ids,
            payload.link_to_today_daily,
            dek,
        )?;

        let final_title: String = {
            let t = payload.title.trim();
            if t.is_empty() {
                format!("{page_title} (Image)")
                    .chars()
                    .take(240)
                    .collect()
            } else {
                t.chars().take(240).collect()
            }
        };

        let mut f_props = serde_json::Map::new();
        f_props.insert("primaryAssetId".into(), Value::String(asset.id.clone()));
        f_props.insert(
            "fileExt".into(),
            Value::String(asset.original_ext.to_ascii_uppercase()),
        );
        f_props.insert(
            "fileSize".into(),
            Value::String(format_file_size(asset.size_bytes)),
        );
        f_props.insert("status".into(), Value::String("Reference".into()));
        f_props.insert("sourceUrl".into(), Value::String(normalized_url.clone()));
        f_props.insert("sourceTitle".into(), Value::String(page_title.clone()));
        f_props.insert("sourceObjectId".into(), Value::String(src_weblink_id.clone()));
        if let Some(ref fav) = favicon_resolved {
            f_props.insert("faviconDataUrl".into(), Value::String(fav.clone()));
        }
        if !related_ids.is_empty() {
            f_props.insert("relatedObjectIds".into(), json!(related_ids));
        }

        let initial_blocks = if note_trimmed.is_empty() {
            vec![BlockInput {
                id: None,
                sort_key: None,
                block_type: "paragraph".into(),
                content: String::new(),
                props: json!({}),
            }]
        } else {
            vec![BlockInput {
                id: None,
                sort_key: None,
                block_type: "paragraph".into(),
                content: note_trimmed.to_string(),
                props: json!({}),
            }]
        };

        let detail = db.create_object_with_options(
            CreateObjectInput {
                space_id: space_id.clone(),
                type_id: file_type_id,
                title: final_title,
                subtitle: Some(format!("{page_title} · {site_name}")),
                icon: Some("image".into()),
                cover_color: None,
                cover_media_id: Some(asset.id),
                daily_date: None,
                properties: Some(Value::Object(f_props)),
                tag_ids: Some(payload.tag_ids),
                collection_ids: Some(payload.collection_ids),
                initial_blocks: Some(initial_blocks),
            },
            false,
            true,
            dek,
        )?;

        (detail, src_weblink_id)
    };

    let _ = ctx.app.emit(
        "clipper:changed",
        json!({
            "spaceId": space_id,
            "objectId": file_detail.object.id,
            "sourceObjectId": source_weblink_id,
            "kind": "image_clip_created",
        }),
    );

    Ok(json!({
        "objectId": file_detail.object.id,
        "sourceWeblinkId": source_weblink_id,
        "spaceId": file_detail.object.space_id,
        "title": file_detail.object.title,
    }))
}

// ============================================================================
// One-Click HKCU Native Messaging Host Registration (Chrome / Edge / Brave)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserRegistrationItem {
    pub browser: String,
    pub label: String,
    pub registered: bool,
    pub registry_value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserExtensionStatus {
    pub host_name: String,
    pub detected_extension_id: Option<String>,
    pub manifest_path: String,
    pub manifest_exists: bool,
    pub executable_path: String,
    pub pipe_name: String,
    pub allowed_extension_ids: Vec<String>,
    pub browsers: Vec<BrowserRegistrationItem>,
    pub extension_dir_hint: Option<String>,
}

pub fn validate_extension_id(raw: &str) -> AppResult<String> {
    let cleaned = raw
        .trim()
        .trim_start_matches("chrome-extension://")
        .trim_start_matches("extension://")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    if cleaned.len() != 32 || !cleaned.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
        return Err(AppError::Validation(format!(
            "拡張機能 ID '{raw}' の形式が正しくありません（a〜p の小文字 32 文字）。"
        )));
    }
    Ok(cleaned)
}

fn extension_roots(cwd: Option<&Path>, exe_path: &Path) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let working_dirs = cwd.into_iter().flat_map(Path::ancestors).take(2);
    for base in working_dirs.chain(exe_path.ancestors().skip(1).take(5)) {
        // Tauri starts in apps/windows or apps/windows/src-tauri during development.
        if base.ends_with("apps/windows") {
            roots.push(base.parent().unwrap().join("browser-extension"));
        }
        roots.push(base.join("apps/browser-extension"));
        // Keep supporting the extension installed beside the executable.
        roots.push(base.join("browser-extension"));
    }
    roots
}

fn find_extension_dir_hint(exe_path: &Path) -> Option<String> {
    extension_roots(std::env::current_dir().ok().as_deref(), exe_path)
        .into_iter()
        .flat_map(|root| [root.join("dist"), root])
        .find(|dir| dir.join("manifest.json").is_file())
        .map(|dir| dir.to_string_lossy().into_owned())
}

#[test]
fn finds_extension_from_workspace_and_installed_layouts() {
    let exe = Path::new("cache/debug/gapacities.exe");
    for cwd in ["repo", "repo/apps/windows", "repo/apps/windows/src-tauri"] {
        let roots = extension_roots(Some(Path::new(cwd)), exe);
        assert!(roots.contains(&PathBuf::from("repo/apps/browser-extension")));
    }
    let roots = extension_roots(None, Path::new("repo/target/release/gapacities.exe"));
    assert!(roots.contains(&PathBuf::from("repo/apps/browser-extension")));
    assert!(roots.contains(&PathBuf::from("repo/target/release/browser-extension")));
}

#[cfg(target_os = "windows")]
mod win_reg {
    use std::ptr;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE,
        REG_SZ,
    };

    use super::win_pipe::to_wide_null;
    use crate::error::{AppError, AppResult};

    pub const BROWSER_REG_KEYS: &[(&str, &str, &str)] = &[
        (
            "chrome",
            "Google Chrome",
            r"Software\Google\Chrome\NativeMessagingHosts\io.gapacities.clipper",
        ),
        (
            "edge",
            "Microsoft Edge",
            r"Software\Microsoft\Edge\NativeMessagingHosts\io.gapacities.clipper",
        ),
        (
            "brave",
            "Brave",
            r"Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\io.gapacities.clipper",
        ),
    ];

    pub fn read_default_string(subkey: &str) -> Option<String> {
        let wide_sub = to_wide_null(subkey);
        let mut hkey: HKEY = ptr::null_mut();
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide_sub.as_ptr(),
                0,
                KEY_READ,
                &mut hkey,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let mut data_type: u32 = 0;
        let mut byte_len: u32 = 0;
        let rc_size = unsafe {
            RegQueryValueExW(
                hkey,
                ptr::null(),
                ptr::null(),
                &mut data_type,
                ptr::null_mut(),
                &mut byte_len,
            )
        };
        if rc_size != ERROR_SUCCESS || data_type != REG_SZ || !(2..=8192).contains(&byte_len) {
            unsafe {
                RegCloseKey(hkey);
            }
            return None;
        }
        let mut buf: Vec<u16> = vec![0u16; (byte_len as usize).div_ceil(2)];
        let rc_val = unsafe {
            RegQueryValueExW(
                hkey,
                ptr::null(),
                ptr::null(),
                &mut data_type,
                buf.as_mut_ptr() as *mut u8,
                &mut byte_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if rc_val != ERROR_SUCCESS {
            return None;
        }
        let trimmed_len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..trimmed_len]))
    }

    pub fn write_default_string(subkey: &str, value: &str) -> AppResult<()> {
        let wide_sub = to_wide_null(subkey);
        let wide_val = to_wide_null(value);
        let mut hkey: HKEY = ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide_sub.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                ptr::null(),
                &mut hkey,
                ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(AppError::Io(format!(
                "レジストリキー作成に失敗しました (error {rc})"
            )));
        }
        let byte_len = (wide_val.len() * std::mem::size_of::<u16>()) as u32;
        let rc_set = unsafe {
            RegSetValueExW(
                hkey,
                ptr::null(),
                0,
                REG_SZ,
                wide_val.as_ptr() as *const u8,
                byte_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if rc_set != ERROR_SUCCESS {
            return Err(AppError::Io(format!(
                "レジストリ値書き込みに失敗しました (error {rc_set})"
            )));
        }
        Ok(())
    }

    pub fn delete_key(subkey: &str) {
        let wide_sub = to_wide_null(subkey);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, wide_sub.as_ptr());
        }
    }
}

fn derive_extension_id_from_public_key_b64(pub_key_b64: &str) -> Option<String> {
    let der = B64.decode(pub_key_b64.trim()).ok()?;
    let digest = Sha256::digest(&der);
    let mut id = String::with_capacity(32);
    for b in &digest[..16] {
        id.push((b'a' + ((b >> 4) & 0x0f)) as char);
        id.push((b'a' + (b & 0x0f)) as char);
    }
    Some(id)
}

/// Prefer the packaged extension ID, falling back to the unpacked manifest's public key.
fn detect_local_extension_id(exe_path: &Path) -> Option<String> {
    let roots = extension_roots(std::env::current_dir().ok().as_deref(), exe_path);
    for root in &roots {
        let id_file = root.join("release").join("extension-id.txt");
        if let Ok(raw) = fs::read_to_string(&id_file)
            && let Ok(valid) = validate_extension_id(&raw)
        {
            return Some(valid);
        }
    }
    for root in &roots {
        let manifest_file = root.join("dist").join("manifest.json");
        if let Ok(raw) = fs::read_to_string(&manifest_file)
            && let Ok(val) = serde_json::from_str::<Value>(&raw)
            && let Some(key_b64) = val.get("key").and_then(|v| v.as_str())
            && let Some(id) = derive_extension_id_from_public_key_b64(key_b64)
        {
            return Some(id);
        }
    }
    None
}

pub fn get_extension_status(app_data_dir: &Path) -> BrowserExtensionStatus {
    let manifest = native_manifest_path(app_data_dir);
    let manifest_str = manifest.to_string_lossy().to_string();
    let exe_path = std::env::current_exe().unwrap_or_default();
    let exe_str = exe_path.to_string_lossy().to_string();
    let detected_id = detect_local_extension_id(&exe_path);

    let mut allowed_ids: Vec<String> = Vec::new();
    let manifest_exists = manifest.is_file();
    if manifest_exists
        && let Ok(text) = fs::read_to_string(&manifest)
        && let Ok(val) = serde_json::from_str::<Value>(&text)
        && let Some(arr) = val.get("allowed_origins").and_then(|v| v.as_array())
    {
        for item in arr.iter().filter_map(|x| x.as_str()) {
            if let Ok(clean) = validate_extension_id(item) {
                allowed_ids.push(clean);
            }
        }
    }
    if allowed_ids.is_empty()
        && let Some(ref det) = detected_id
    {
        allowed_ids.push(det.clone());
    }

    #[cfg(target_os = "windows")]
    let browsers: Vec<BrowserRegistrationItem> = win_reg::BROWSER_REG_KEYS
        .iter()
        .map(|(id, label, subkey)| {
            let val = win_reg::read_default_string(subkey);
            let registered = manifest_exists
                && val
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case(&manifest_str));
            BrowserRegistrationItem {
                browser: (*id).to_string(),
                label: (*label).to_string(),
                registered,
                registry_value: val,
            }
        })
        .collect();

    #[cfg(not(target_os = "windows"))]
    let browsers: Vec<BrowserRegistrationItem> = Vec::new();

    BrowserExtensionStatus {
        host_name: NATIVE_HOST_NAME.to_string(),
        detected_extension_id: detected_id,
        manifest_path: manifest_str,
        manifest_exists,
        executable_path: exe_str,
        pipe_name: pipe_name(),
        allowed_extension_ids: allowed_ids,
        browsers,
        extension_dir_hint: find_extension_dir_hint(&exe_path),
    }
}

pub fn register_extension_host(
    app_data_dir: &Path,
    extension_ids: Vec<String>,
    browsers: Vec<String>,
) -> AppResult<BrowserExtensionStatus> {
    let exe_path = std::env::current_exe()
        .map_err(|e| AppError::Io(format!("実行ファイルパスの解決に失敗しました: {e}")))?;

    let mut clean_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in extension_ids {
        if raw.trim().is_empty() {
            continue;
        }
        let valid = validate_extension_id(&raw)?;
        if seen.insert(valid.clone()) {
            clean_ids.push(valid);
        }
    }
    if clean_ids.is_empty() {
        if let Some(detected) = detect_local_extension_id(&exe_path) {
            clean_ids.push(detected);
        } else {
            return Err(AppError::Validation(
                "許可する拡張機能 ID（Chrome / Edge の拡張機能画面に表示される 32 文字）を入力してください。".into(),
            ));
        }
    }
    let manifest_path = native_manifest_path(app_data_dir);
    if let Some(parent) = manifest_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let allowed_origins: Vec<String> = clean_ids
        .iter()
        .map(|id| format!("chrome-extension://{id}/"))
        .collect();
    let manifest_json = json!({
        "name": NATIVE_HOST_NAME,
        "description": "Gapacities Local Browser Clipper Native Messaging Host",
        "path": exe_path.to_string_lossy().to_string(),
        "type": "stdio",
        "allowed_origins": allowed_origins,
    });
    let pretty = serde_json::to_string_pretty(&manifest_json)?;
    fs::write(&manifest_path, pretty)?;

    #[cfg(target_os = "windows")]
    {
        let manifest_str = manifest_path.to_string_lossy().to_string();
        let selected: HashSet<String> = browsers
            .into_iter()
            .map(|b| b.trim().to_ascii_lowercase())
            .collect();
        for (id, _label, subkey) in win_reg::BROWSER_REG_KEYS {
            if selected.is_empty() || selected.contains(*id) {
                win_reg::write_default_string(subkey, &manifest_str)?;
            } else {
                win_reg::delete_key(subkey);
            }
        }
    }

    diagnostics::log_event("INFO", "clipper", "Registered Native Messaging host manifest");
    Ok(get_extension_status(app_data_dir))
}

pub fn unregister_extension_host(app_data_dir: &Path) -> AppResult<BrowserExtensionStatus> {
    #[cfg(target_os = "windows")]
    {
        for (_id, _label, subkey) in win_reg::BROWSER_REG_KEYS {
            win_reg::delete_key(subkey);
        }
    }
    let manifest_path = native_manifest_path(app_data_dir);
    if manifest_path.exists() {
        let _ = fs::remove_file(&manifest_path);
    }
    diagnostics::log_event("INFO", "clipper", "Unregistered Native Messaging host manifest");
    Ok(get_extension_status(app_data_dir))
}
