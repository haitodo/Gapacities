use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{App, Monitor, WebviewWindow, WindowEvent};

use crate::diagnostics;
use crate::error::{AppError, AppResult};
use crate::vault_crypto;

pub const WINDOW_STATE_FILE: &str = "window_state.json";
pub const DEFAULT_LOGICAL_WIDTH: f64 = 1400.0;
pub const DEFAULT_LOGICAL_HEIGHT: f64 = 900.0;
pub const MIN_LOGICAL_WIDTH: f64 = 960.0;
pub const MIN_LOGICAL_HEIGHT: f64 = 640.0;

const WINDOW_STATE_VERSION: u32 = 1;
const MAX_STATE_FILE_BYTES: u64 = 16 * 1024;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
const MIN_REASONABLE_DIM: u32 = 100;
const MAX_REASONABLE_DIM: u32 = 32_768;
const MAX_REASONABLE_COORD: i32 = 65_536;

fn default_version() -> u32 {
    WINDOW_STATE_VERSION
}

fn default_scale_factor() -> f64 {
    1.0
}

fn sanitize_scale_factor(scale: f64) -> f64 {
    if scale.is_finite() && (0.25..=10.0).contains(&scale) {
        scale
    } else {
        1.0
    }
}

/// Persisted top-level window geometry and state stored in `%LOCALAPPDATA%\io.gapacities.desktop\window_state.json`.
/// Stores physical coordinates and inner (client) dimensions to guarantee zero-drift restoration across
/// multi-monitor and mixed-DPI Windows configurations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedWindowState {
    #[serde(default = "default_version")]
    pub version: u32,
    /// Outer window top-left X in physical screen pixels (`outer_position().x` / `GetWindowRect().left`).
    pub x: i32,
    /// Outer window top-left Y in physical screen pixels (`outer_position().y` / `GetWindowRect().top`).
    pub y: i32,
    /// Client (inner) width in physical pixels (`inner_size().width`).
    pub width: u32,
    /// Client (inner) height in physical pixels (`inner_size().height`).
    pub height: u32,
    /// Monitor DPI scale factor at which `width` and `height` were recorded.
    #[serde(default = "default_scale_factor")]
    pub scale_factor: f64,
    /// Whether the window was maximized.
    #[serde(default)]
    pub maximized: bool,
}

impl SavedWindowState {
    pub fn new(x: i32, y: i32, width: u32, height: u32, scale_factor: f64, maximized: bool) -> Self {
        Self {
            version: WINDOW_STATE_VERSION,
            x,
            y,
            width,
            height,
            scale_factor: sanitize_scale_factor(scale_factor),
            maximized,
        }
    }

    pub fn from_restore_plan(plan: &RestorePlan) -> Self {
        Self::new(
            plan.x,
            plan.y,
            plan.width,
            plan.height,
            plan.scale_factor,
            plan.maximized,
        )
    }

    pub fn is_sane(&self) -> bool {
        self.version >= 1
            && (MIN_REASONABLE_DIM..=MAX_REASONABLE_DIM).contains(&self.width)
            && (MIN_REASONABLE_DIM..=MAX_REASONABLE_DIM).contains(&self.height)
            && (-MAX_REASONABLE_COORD..=MAX_REASONABLE_COORD).contains(&self.x)
            && (-MAX_REASONABLE_COORD..=MAX_REASONABLE_COORD).contains(&self.y)
            && self.scale_factor.is_finite()
            && (0.25..=10.0).contains(&self.scale_factor)
    }
}

/// Pure monitor descriptor used for deterministic placement validation and unit testing.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub work_x: i32,
    pub work_y: i32,
    pub work_width: u32,
    pub work_height: u32,
    pub scale_factor: f64,
    pub is_primary: bool,
}

impl MonitorRect {
    pub fn from_tauri_monitor(monitor: &Monitor, is_primary: bool) -> Self {
        let pos = *monitor.position();
        let size = *monitor.size();
        let work = *monitor.work_area();
        let (work_x, work_y, work_width, work_height) =
            if work.size.width > 0 && work.size.height > 0 {
                (
                    work.position.x,
                    work.position.y,
                    work.size.width,
                    work.size.height,
                )
            } else {
                (pos.x, pos.y, size.width, size.height)
            };
        Self {
            x: pos.x,
            y: pos.y,
            width: size.width,
            height: size.height,
            work_x,
            work_y,
            work_width,
            work_height,
            scale_factor: sanitize_scale_factor(monitor.scale_factor()),
            is_primary,
        }
    }

    fn same_bounds(&self, other: &MonitorRect) -> bool {
        self.x == other.x
            && self.y == other.y
            && self.width == other.width
            && self.height == other.height
    }
}

/// Concrete physical-pixel restoration plan resolved against currently connected monitors.
#[derive(Debug, Clone, PartialEq)]
pub struct RestorePlan {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub maximized: bool,
    pub target_monitor_work_x: i32,
    pub target_monitor_work_y: i32,
    pub target_monitor_scale: f64,
}

impl RestorePlan {
    pub fn initial_logical_size(&self) -> (f64, f64) {
        let scale = sanitize_scale_factor(self.target_monitor_scale);
        let lw = (f64::from(self.width) / scale).max(MIN_LOGICAL_WIDTH);
        let lh = (f64::from(self.height) / scale).max(MIN_LOGICAL_HEIGHT);
        (lw, lh)
    }
}

#[derive(Clone, Copy)]
struct RectI64 {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

fn intersection_area(a: RectI64, b: RectI64) -> i64 {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    if right > left && bottom > top {
        (right - left).saturating_mul(bottom - top)
    } else {
        0
    }
}

fn horizontal_overlap(a_left: i64, a_width: i64, b_left: i64, b_width: i64) -> i64 {
    let left = a_left.max(b_left);
    let right = (a_left + a_width).min(b_left + b_width);
    (right - left).max(0)
}

fn min_physical_dims_for_monitor(monitor: &MonitorRect) -> (u32, u32) {
    let scale = sanitize_scale_factor(monitor.scale_factor);
    let min_w = ((MIN_LOGICAL_WIDTH * scale).round() as u32)
        .max(MIN_REASONABLE_DIM)
        .min(monitor.work_width.max(1));
    let min_h = ((MIN_LOGICAL_HEIGHT * scale).round() as u32)
        .max(MIN_REASONABLE_DIM)
        .min(monitor.work_height.max(1));
    (min_w, min_h)
}

fn centered_bounds_on_monitor(
    width: u32,
    height: u32,
    from_scale: f64,
    target: &MonitorRect,
) -> (i32, i32, u32, u32) {
    let from_scale = sanitize_scale_factor(from_scale);
    let to_scale = sanitize_scale_factor(target.scale_factor);
    let scaled_w = ((f64::from(width) / from_scale) * to_scale)
        .round()
        .clamp(1.0, f64::from(MAX_REASONABLE_DIM)) as u32;
    let scaled_h = ((f64::from(height) / from_scale) * to_scale)
        .round()
        .clamp(1.0, f64::from(MAX_REASONABLE_DIM)) as u32;

    let (min_w, min_h) = min_physical_dims_for_monitor(target);
    let clamped_w = scaled_w.clamp(min_w, target.work_width.max(min_w));
    let clamped_h = scaled_h.clamp(min_h, target.work_height.max(min_h));

    let x = target.work_x
        + ((i64::from(target.work_width) - i64::from(clamped_w)).max(0) / 2) as i32;
    let y = target.work_y
        + ((i64::from(target.work_height) - i64::from(clamped_h)).max(0) / 2) as i32;
    (x, y, clamped_w, clamped_h)
}

/// Find the monitor that has the largest intersection with `(x, y, width, height)`.
/// Checks `work_area` first and falls back to full monitor bounds.
pub fn best_monitor_for_rect(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    monitors: &[MonitorRect],
) -> Option<&MonitorRect> {
    let rect = RectI64 {
        x: i64::from(x),
        y: i64::from(y),
        w: i64::from(width),
        h: i64::from(height),
    };

    let best_work = monitors
        .iter()
        .map(|m| {
            let work = RectI64 {
                x: i64::from(m.work_x),
                y: i64::from(m.work_y),
                w: i64::from(m.work_width),
                h: i64::from(m.work_height),
            };
            (intersection_area(rect, work), m)
        })
        .filter(|(area, _)| *area > 0)
        .max_by_key(|(area, _)| *area)
        .map(|(_, m)| m);

    if best_work.is_some() {
        return best_work;
    }

    monitors
        .iter()
        .map(|m| {
            let full = RectI64 {
                x: i64::from(m.x),
                y: i64::from(m.y),
                w: i64::from(m.width),
                h: i64::from(m.height),
            };
            (intersection_area(rect, full), m)
        })
        .filter(|(area, _)| *area > 0)
        .max_by_key(|(area, _)| *area)
        .map(|(_, m)| m)
}

/// Resolve a saved window state against currently attached monitors.
/// - If the saved window is visible and its titlebar is reachable on the connected monitors, preserves
///   the exact physical `(x, y, width, height)` (including Windows Aero Snap / negative secondary coords).
/// - If the target monitor shrank or the titlebar went off-screen, clamps cleanly into the target work area.
/// - If the monitor was disconnected, relocates and centers the DPI-scaled window onto the primary monitor.
pub fn resolve_restore_plan(
    saved: &SavedWindowState,
    monitors: &[MonitorRect],
) -> Option<RestorePlan> {
    if !saved.is_sane() || monitors.is_empty() {
        return None;
    }

    let Some(target) = best_monitor_for_rect(saved.x, saved.y, saved.width, saved.height, monitors)
    else {
        // Previous monitor was disconnected — relocate cleanly to primary monitor (or first available)
        let fallback = monitors
            .iter()
            .find(|m| m.is_primary)
            .unwrap_or(&monitors[0]);
        let (x, y, width, height) = centered_bounds_on_monitor(
            saved.width,
            saved.height,
            saved.scale_factor,
            fallback,
        );
        return Some(RestorePlan {
            x,
            y,
            width,
            height,
            scale_factor: fallback.scale_factor,
            maximized: saved.maximized,
            target_monitor_work_x: fallback.work_x,
            target_monitor_work_y: fallback.work_y,
            target_monitor_scale: fallback.scale_factor,
        });
    };

    let (min_w, min_h) = min_physical_dims_for_monitor(target);

    // Compute virtual desktop bounding box across all connected monitors
    let virt_left = monitors.iter().map(|m| i64::from(m.x)).min().unwrap_or(0);
    let virt_top = monitors.iter().map(|m| i64::from(m.y)).min().unwrap_or(0);
    let virt_right = monitors
        .iter()
        .map(|m| i64::from(m.x) + i64::from(m.width))
        .max()
        .unwrap_or(0);
    let virt_bottom = monitors
        .iter()
        .map(|m| i64::from(m.y) + i64::from(m.height))
        .max()
        .unwrap_or(0);
    let virt_w = (virt_right - virt_left).max(1);
    let virt_h = (virt_bottom - virt_top).max(1);

    // Count how many monitors have meaningful overlap with the saved rectangle
    // (ignore tiny <= 24px shadow-border overhang onto an adjacent monitor during Aero Snap).
    let rx = i64::from(saved.x);
    let ry = i64::from(saved.y);
    let rw = i64::from(saved.width);
    let rh = i64::from(saved.height);
    let significant_overlap_monitors = monitors
        .iter()
        .filter(|m| {
            let h_ov = horizontal_overlap(rx, rw, i64::from(m.x), i64::from(m.width));
            let v_ov = horizontal_overlap(ry, rh, i64::from(m.y), i64::from(m.height));
            let edge_slack = (24.0 * sanitize_scale_factor(m.scale_factor)).round() as i64;
            h_ov > edge_slack && v_ov > edge_slack
        })
        .count();

    let size_ok = saved.width >= min_w
        && saved.height >= min_h
        && rw <= virt_w
        && rh <= virt_h
        && (significant_overlap_monitors > 1
            || (saved.width <= target.width && saved.height <= target.height));

    // Verify that the titlebar drag strip is reachable on at least one monitor's work area.
    // Allow a small negative top tolerance for Windows 11 undecorated-shadow top insets.
    let titlebar_accessible = monitors.iter().any(|m| {
        let scale = sanitize_scale_factor(m.scale_factor);
        let min_grab_w = ((160.0 * scale).round() as i64)
            .min((rw / 2).max(1))
            .max(1);
        let min_grab_h = (36.0 * scale).round() as i64;
        let top_tol = (10.0 * scale).round() as i64;

        let h_ov = horizontal_overlap(rx, rw, i64::from(m.work_x), i64::from(m.work_width));
        let top_ok = ry >= i64::from(m.work_y) - top_tol;
        let bottom_ok = ry + min_grab_h <= i64::from(m.work_y) + i64::from(m.work_height);
        h_ov >= min_grab_w && top_ok && bottom_ok
    });

    if size_ok && titlebar_accessible {
        return Some(RestorePlan {
            x: saved.x,
            y: saved.y,
            width: saved.width,
            height: saved.height,
            scale_factor: target.scale_factor,
            maximized: saved.maximized,
            target_monitor_work_x: target.work_x,
            target_monitor_work_y: target.work_y,
            target_monitor_scale: target.scale_factor,
        });
    }

    // Clamp cleanly onto the target monitor's work area
    let width = saved.width.clamp(min_w, target.work_width.max(min_w));
    let height = saved.height.clamp(min_h, target.work_height.max(min_h));
    let max_x = target.work_x + (i64::from(target.work_width) - i64::from(width)).max(0) as i32;
    let max_y = target.work_y + (i64::from(target.work_height) - i64::from(height)).max(0) as i32;
    let x = saved.x.clamp(target.work_x, max_x);
    let y = saved.y.clamp(target.work_y, max_y);

    Some(RestorePlan {
        x,
        y,
        width,
        height,
        scale_factor: target.scale_factor,
        maximized: saved.maximized,
        target_monitor_work_x: target.work_x,
        target_monitor_work_y: target.work_y,
        target_monitor_scale: target.scale_factor,
    })
}

/// If a maximized window was moved directly to a different monitor (e.g. via `Win+Shift+Left/Right`),
/// re-anchor its saved normal bounds onto `current_monitor` so next startup maximizes on the right
/// monitor and unmaximizing restores onto that same monitor cleanly.
pub fn reanchor_normal_state_to_monitor(
    state: &mut SavedWindowState,
    current_monitor: &MonitorRect,
    all_monitors: &[MonitorRect],
) {
    let normal_monitor = best_monitor_for_rect(
        state.x,
        state.y,
        state.width,
        state.height,
        all_monitors,
    );
    if let Some(nm) = normal_monitor
        && nm.same_bounds(current_monitor)
    {
        return;
    }

    let (x, y, width, height) = centered_bounds_on_monitor(
        state.width,
        state.height,
        state.scale_factor,
        current_monitor,
    );
    state.x = x;
    state.y = y;
    state.width = width;
    state.height = height;
    state.scale_factor = current_monitor.scale_factor;
}

pub fn load_saved_window_state(app_data_dir: &Path) -> Option<SavedWindowState> {
    let path = app_data_dir.join(WINDOW_STATE_FILE);
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_STATE_FILE_BYTES {
        diagnostics::log_event(
            "WARN",
            "window",
            "Ignoring window_state.json due to unexpected file size",
        );
        return None;
    }
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(err) => {
            diagnostics::log_event("WARN", "window", &format!("Failed reading window state: {err}"));
            return None;
        }
    };
    let parsed: SavedWindowState = match serde_json::from_slice(&bytes) {
        Ok(s) => s,
        Err(err) => {
            diagnostics::log_event("WARN", "window", &format!("Failed parsing window state: {err}"));
            return None;
        }
    };
    if !parsed.is_sane() {
        diagnostics::log_event("WARN", "window", "Ignoring out-of-range window state values");
        return None;
    }
    Some(parsed)
}

pub fn save_window_state_atomic(path: &Path, state: &SavedWindowState) -> AppResult<()> {
    if !state.is_sane() {
        return Err(AppError::Validation("Window state is out of range".into()));
    }
    let bytes = serde_json::to_vec_pretty(state)?;
    vault_crypto::atomic_write_file(path, &bytes)
}

pub fn collect_app_monitors(app: &App) -> Vec<MonitorRect> {
    let monitors = app.available_monitors().unwrap_or_default();
    let primary = app.primary_monitor().ok().flatten();
    collect_monitors_from_slice(&monitors, primary.as_ref())
}

fn collect_window_monitors(window: &WebviewWindow) -> Vec<MonitorRect> {
    let monitors = window.available_monitors().unwrap_or_default();
    let primary = window.primary_monitor().ok().flatten();
    collect_monitors_from_slice(&monitors, primary.as_ref())
}

fn collect_monitors_from_slice(monitors: &[Monitor], primary: Option<&Monitor>) -> Vec<MonitorRect> {
    monitors
        .iter()
        .map(|m| {
            let is_primary = primary
                .map(|p| p.position() == m.position() && p.size() == m.size())
                .unwrap_or_else(|| m.position().x == 0 && m.position().y == 0);
            MonitorRect::from_tauri_monitor(m, is_primary)
        })
        .collect()
}

// ---------- Platform-Specific Window Placement & Live State Queries ----------

#[cfg(target_os = "windows")]
fn measure_window_rect(hwnd: *mut core::ffi::c_void) -> Option<(i32, i32, u32, u32, i32, i32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

    let mut win_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut client_rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        if GetWindowRect(hwnd, &mut win_rect) == 0 || GetClientRect(hwnd, &mut client_rect) == 0 {
            return None;
        }
    }
    let outer_w = win_rect.right - win_rect.left;
    let outer_h = win_rect.bottom - win_rect.top;
    let inner_w = client_rect.right - client_rect.left;
    let inner_h = client_rect.bottom - client_rect.top;
    if inner_w < MIN_REASONABLE_DIM as i32 || inner_h < MIN_REASONABLE_DIM as i32 {
        return None;
    }
    let dx = (outer_w - inner_w).max(0);
    let dy = (outer_h - inner_h).max(0);
    Some((
        win_rect.left,
        win_rect.top,
        inner_w as u32,
        inner_h as u32,
        dx,
        dy,
    ))
}

#[cfg(target_os = "windows")]
fn apply_exact_rect_windows(hwnd: *mut core::ffi::c_void, plan: &RestorePlan) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
    };

    let (dx, dy) = measure_window_rect(hwnd)
        .map(|(_, _, _, _, dx, dy)| (dx, dy))
        .unwrap_or((0, 0));
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            plan.x,
            plan.y,
            (plan.width as i32).saturating_add(dx),
            (plan.height as i32).saturating_add(dy),
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Apply the restored normal physical position & inner size synchronously BEFORE the window is shown.
/// On Windows, uses a two-pass `SetWindowPos` sequence so cross-DPI monitor transitions settle `tao`'s
/// internal `scale_factor` and `WM_NCCALCSIZE` insets before locking in exact pixel bounds.
pub fn apply_restore_plan_before_show(window: &WebviewWindow, plan: &RestorePlan) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
        };

        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        let hwnd = hwnd.0;

        // Pass 1: Move the hidden window onto the target monitor's work-area origin so Windows
        // triggers `WM_DPICHANGED` if the target monitor DPI differs from the primary monitor.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                plan.target_monitor_work_x,
                plan.target_monitor_work_y,
                plan.width as i32,
                plan.height as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }

        // Pass 2: Re-apply exact physical position and outer size (= inner size + target DPI insets).
        apply_exact_rect_windows(hwnd, plan);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = window.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
            plan.x, plan.y,
        )));
        let _ = window.set_size(tauri::Size::Physical(tauri::PhysicalSize::new(
            plan.width,
            plan.height,
        )));
    }
}

/// Re-verify the exact restored physical rect immediately after cloaked `window.show()` (and before
/// `window.maximize()` / uncloaking). Catches any deferred `WM_DPICHANGED` that Windows held until
/// `WS_VISIBLE` was set, ensuring zero drift on mixed-DPI multi-monitor setups.
pub fn verify_restore_plan_after_show(window: &WebviewWindow, plan: &RestorePlan) {
    #[cfg(target_os = "windows")]
    {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        let hwnd = hwnd.0;
        if let Some((cur_x, cur_y, cur_w, cur_h, _, _)) = measure_window_rect(hwnd)
            && (cur_x != plan.x || cur_y != plan.y || cur_w != plan.width || cur_h != plan.height)
        {
            apply_exact_rect_windows(hwnd, plan);
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, plan);
    }
}

fn is_window_minimized(window: &WebviewWindow) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
        if let Ok(hwnd) = window.hwnd()
            && unsafe { IsIconic(hwnd.0) } != 0
        {
            return true;
        }
    }
    window.is_minimized().unwrap_or(false)
}

fn is_window_maximized(window: &WebviewWindow) -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;
        // `IsZoomed` reflects WS_MAXIMIZE immediately during WM_WINDOWPOSCHANGED, before tao's
        // WM_SIZE updates its internal WindowFlags::MAXIMIZED bit.
        if let Ok(hwnd) = window.hwnd() {
            return unsafe { IsZoomed(hwnd.0) } != 0;
        }
    }
    window.is_maximized().unwrap_or(false)
}

fn read_normal_geometry(window: &WebviewWindow) -> Option<(i32, i32, u32, u32, f64)> {
    let scale = sanitize_scale_factor(window.scale_factor().unwrap_or(1.0));

    #[cfg(target_os = "windows")]
    {
        if let Ok(hwnd) = window.hwnd()
            && let Some((x, y, width, height, _, _)) = measure_window_rect(hwnd.0)
        {
            return Some((x, y, width, height, scale));
        }
    }

    let pos = window.outer_position().ok()?;
    let size = window.inner_size().ok()?;
    if size.width < MIN_REASONABLE_DIM || size.height < MIN_REASONABLE_DIM {
        return None;
    }
    Some((pos.x, pos.y, size.width, size.height, scale))
}

fn synthesize_default_on_monitor(monitor: &MonitorRect, maximized: bool) -> SavedWindowState {
    let default_w = (DEFAULT_LOGICAL_WIDTH * monitor.scale_factor).round() as u32;
    let default_h = (DEFAULT_LOGICAL_HEIGHT * monitor.scale_factor).round() as u32;
    let (x, y, width, height) =
        centered_bounds_on_monitor(default_w, default_h, monitor.scale_factor, monitor);
    SavedWindowState::new(x, y, width, height, monitor.scale_factor, maximized)
}

// ---------- Live Window State Tracker & Debounced Atomic Persister ----------

struct TrackerInner {
    current: Option<SavedWindowState>,
    last_persisted: Option<SavedWindowState>,
    last_changed_at: Option<Instant>,
    save_scheduled: bool,
}

pub struct WindowStateController {
    path: PathBuf,
    tracking_enabled: AtomicBool,
    inner: Mutex<TrackerInner>,
    io_lock: Mutex<()>,
}

impl WindowStateController {
    pub fn new(
        app_data_dir: &Path,
        initial_state: Option<SavedWindowState>,
        already_persisted: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            path: app_data_dir.join(WINDOW_STATE_FILE),
            tracking_enabled: AtomicBool::new(false),
            inner: Mutex::new(TrackerInner {
                last_persisted: if already_persisted {
                    initial_state.clone()
                } else {
                    None
                },
                current: initial_state,
                last_changed_at: None,
                save_scheduled: false,
            }),
            io_lock: Mutex::new(()),
        })
    }

    /// Enable live tracking once the window is revealed to the user.
    /// Prevents startup cloaking/restore events or conflicting second instances from clobbering disk state.
    pub fn enable_tracking(&self) {
        self.tracking_enabled.store(true, Ordering::Release);
    }

    /// On a fresh install (no saved state), record the newly-created centered default window bounds
    /// so even an immediate maximize or close preserves sane normal bounds.
    pub fn seed_from_window_if_empty(&self, window: &WebviewWindow) {
        if is_window_minimized(window) || is_window_maximized(window) {
            return;
        }
        let Some((x, y, width, height, scale)) = read_normal_geometry(window) else {
            return;
        };
        let candidate = SavedWindowState::new(x, y, width, height, scale, false);
        if !candidate.is_sane() {
            return;
        }
        if let Ok(mut guard) = self.inner.lock()
            && guard.current.is_none()
        {
            guard.current = Some(candidate);
        }
    }

    pub fn on_window_event(self: &Arc<Self>, window: &WebviewWindow, event: &WindowEvent) {
        match event {
            WindowEvent::Moved(_)
            | WindowEvent::Resized(_)
            | WindowEvent::ScaleFactorChanged { .. } => {
                if !self.tracking_enabled.load(Ordering::Acquire) {
                    return;
                }
                self.capture_from_window(window, true);
            }
            WindowEvent::CloseRequested { .. } => {
                if !self.tracking_enabled.load(Ordering::Acquire) {
                    return;
                }
                self.capture_from_window(window, false);
                self.flush_now();
            }
            WindowEvent::Destroyed => {
                if !self.tracking_enabled.load(Ordering::Acquire) {
                    return;
                }
                self.flush_now();
            }
            _ => {}
        }
    }

    fn capture_from_window(self: &Arc<Self>, window: &WebviewWindow, schedule_save: bool) {
        // Never overwrite saved geometry with minimized (-32000, -32000, 0x0) or fullscreen bounds.
        if is_window_minimized(window) || window.is_fullscreen().unwrap_or(false) {
            return;
        }

        let maximized = is_window_maximized(window);
        let changed = if maximized {
            let cur_mon = window.current_monitor().ok().flatten();
            let all_mons = collect_window_monitors(window);
            let cur_mon_rect = cur_mon.as_ref().map(|cm| {
                all_mons
                    .iter()
                    .find(|m| m.x == cm.position().x && m.y == cm.position().y && m.width == cm.size().width && m.height == cm.size().height)
                    .cloned()
                    .unwrap_or_else(|| MonitorRect::from_tauri_monitor(cm, false))
            });

            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            let prev = guard.current.clone();
            match (&mut guard.current, cur_mon_rect.as_ref()) {
                (Some(cur), Some(mon)) => {
                    cur.maximized = true;
                    if !all_mons.is_empty() {
                        reanchor_normal_state_to_monitor(cur, mon, &all_mons);
                    }
                }
                (Some(cur), None) => {
                    cur.maximized = true;
                }
                (None, Some(mon)) => {
                    guard.current = Some(synthesize_default_on_monitor(mon, true));
                }
                (None, None) => {}
            }
            guard.current != prev || guard.current != guard.last_persisted
        } else {
            let Some((x, y, width, height, scale)) = read_normal_geometry(window) else {
                return;
            };
            let next = SavedWindowState::new(x, y, width, height, scale, false);
            if !next.is_sane() {
                return;
            }
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            let changed = guard.current.as_ref() != Some(&next)
                || guard.last_persisted.as_ref() != Some(&next);
            guard.current = Some(next);
            changed
        };

        if changed && schedule_save {
            self.schedule_debounced_save();
        }
    }

    fn schedule_debounced_save(self: &Arc<Self>) {
        let should_spawn = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            guard.last_changed_at = Some(Instant::now());
            if guard.save_scheduled {
                false
            } else {
                guard.save_scheduled = true;
                true
            }
        };

        if should_spawn {
            let this = Arc::clone(self);
            std::thread::spawn(move || {
                loop {
                    let wait_for = {
                        let Ok(mut guard) = this.inner.lock() else {
                            return;
                        };
                        let Some(changed_at) = guard.last_changed_at else {
                            guard.save_scheduled = false;
                            return;
                        };
                        let elapsed = changed_at.elapsed();
                        if elapsed < SAVE_DEBOUNCE {
                            SAVE_DEBOUNCE - elapsed
                        } else {
                            guard.last_changed_at = None;
                            guard.save_scheduled = false;
                            break;
                        }
                    };
                    std::thread::sleep(wait_for);
                }
                this.flush_now();
            });
        }
    }

    /// Synchronously persist the latest tracked window state if it differs from the last written state.
    pub fn flush_now(&self) {
        let Ok(_io_guard) = self.io_lock.lock() else {
            return;
        };
        let to_write = {
            let Ok(guard) = self.inner.lock() else {
                return;
            };
            if guard.current.is_some() && guard.current != guard.last_persisted {
                guard.current.clone()
            } else {
                None
            }
        };

        let Some(snapshot) = to_write else {
            return;
        };

        match save_window_state_atomic(&self.path, &snapshot) {
            Ok(()) => {
                if let Ok(mut guard) = self.inner.lock() {
                    guard.last_persisted = Some(snapshot);
                }
            }
            Err(err) => {
                diagnostics::log_event("WARN", "window", &format!("Failed saving window state: {err}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn mon(
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        work_h: u32,
        scale: f64,
        is_primary: bool,
    ) -> MonitorRect {
        MonitorRect {
            x,
            y,
            width: w,
            height: h,
            work_x: x,
            work_y: y,
            work_width: w,
            work_height: work_h,
            scale_factor: scale,
            is_primary,
        }
    }

    #[test]
    fn restores_exact_position_and_size_on_primary_monitor() {
        let monitors = vec![mon(0, 0, 1920, 1080, 1040, 1.0, true)];
        let saved = SavedWindowState::new(180, 75, 1360, 880, 1.0, false);

        let plan = resolve_restore_plan(&saved, &monitors).expect("plan should resolve");
        assert_eq!(plan.x, 180);
        assert_eq!(plan.y, 75);
        assert_eq!(plan.width, 1360);
        assert_eq!(plan.height, 880);
        assert!(!plan.maximized);
    }

    #[test]
    fn restores_exact_position_on_secondary_left_monitor_with_negative_coords_and_mixed_dpi() {
        let monitors = vec![
            mon(0, 0, 3840, 2160, 2088, 1.5, true),
            mon(-1920, 0, 1920, 1080, 1040, 1.0, false),
        ];
        let saved = SavedWindowState::new(-1750, 90, 1280, 820, 1.0, false);

        let plan = resolve_restore_plan(&saved, &monitors).expect("plan should resolve");
        assert_eq!(plan.x, -1750);
        assert_eq!(plan.y, 90);
        assert_eq!(plan.width, 1280);
        assert_eq!(plan.height, 820);
        assert_eq!(plan.target_monitor_work_x, -1920);
        assert_eq!(plan.target_monitor_work_y, 0);
        assert!((plan.target_monitor_scale - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn restores_exact_aero_snapped_window_with_invisible_shadow_inset_on_right_monitor() {
        let monitors = vec![
            mon(0, 0, 1920, 1080, 1040, 1.0, true),
            mon(1920, 0, 1920, 1080, 1040, 1.0, false),
        ];
        // Windows left-half Aero Snap on right monitor has -8px shadow overhang at x = 1912
        let saved = SavedWindowState::new(1912, 0, 960, 1039, 1.0, false);

        let plan = resolve_restore_plan(&saved, &monitors).expect("plan should resolve");
        assert_eq!(plan.x, 1912);
        assert_eq!(plan.y, 0);
        assert_eq!(plan.width, 960);
        assert_eq!(plan.height, 1039);
        assert_eq!(plan.target_monitor_work_x, 1920);
    }

    #[test]
    fn restores_maximized_flag_alongside_normal_bounds_on_secondary_monitor() {
        let monitors = vec![
            mon(0, 0, 1920, 1080, 1040, 1.0, true),
            mon(1920, 0, 2560, 1440, 1392, 1.25, false),
        ];
        let saved = SavedWindowState::new(2100, 120, 1600, 1000, 1.25, true);

        let plan = resolve_restore_plan(&saved, &monitors).expect("plan should resolve");
        assert_eq!(plan.x, 2100);
        assert_eq!(plan.y, 120);
        assert_eq!(plan.width, 1600);
        assert_eq!(plan.height, 1000);
        assert!(plan.maximized);
        assert_eq!(plan.target_monitor_work_x, 1920);
        assert!((plan.target_monitor_scale - 1.25).abs() < f64::EPSILON);
    }

    #[test]
    fn relocates_and_dpi_scales_window_when_secondary_monitor_disconnected() {
        // Previously on secondary 1920x1080 @ 100% (x = 3840..5760), now only primary 4K @ 150% remains
        let monitors = vec![mon(0, 0, 3840, 2160, 2088, 1.5, true)];
        let saved = SavedWindowState::new(4000, 100, 1200, 800, 1.0, false);

        let plan = resolve_restore_plan(&saved, &monitors).expect("plan should resolve");
        // Logical 1200x800 scaled to 150% => 1800x1200, centered in 3840x2088
        assert_eq!(plan.width, 1800);
        assert_eq!(plan.height, 1200);
        assert_eq!(plan.x, (3840 - 1800) / 2);
        assert_eq!(plan.y, (2088 - 1200) / 2);
        assert_eq!(plan.target_monitor_work_x, 0);
        assert!(!plan.maximized);
    }

    #[test]
    fn clamps_offscreen_titlebar_back_into_work_area() {
        let monitors = vec![mon(0, 0, 1920, 1080, 1040, 1.0, true)];
        // Titlebar pushed above top of monitor
        let saved_top = SavedWindowState::new(200, -120, 1200, 800, 1.0, false);
        let plan_top = resolve_restore_plan(&saved_top, &monitors).expect("plan should resolve");
        assert_eq!(plan_top.y, 0);
        assert_eq!(plan_top.x, 200);
        assert_eq!(plan_top.width, 1200);
        assert_eq!(plan_top.height, 800);

        // Window pushed nearly off the bottom-right corner
        let saved_br = SavedWindowState::new(1860, 1020, 1200, 800, 1.0, false);
        let plan_br = resolve_restore_plan(&saved_br, &monitors).expect("plan should resolve");
        assert_eq!(plan_br.x, 1920 - 1200);
        assert_eq!(plan_br.y, 1040 - 800);
    }

    #[test]
    fn clamps_oversized_window_after_monitor_resolution_drop() {
        let monitors = vec![mon(0, 0, 1920, 1080, 1040, 1.0, true)];
        // Previously 2400x1300 on a 4K screen, now monitor is 1080p
        let saved = SavedWindowState::new(100, 50, 2400, 1300, 1.0, false);

        let plan = resolve_restore_plan(&saved, &monitors).expect("plan should resolve");
        assert_eq!(plan.width, 1920);
        assert_eq!(plan.height, 1040);
        assert_eq!(plan.x, 0);
        assert_eq!(plan.y, 0);
    }

    #[test]
    fn reanchors_maximized_window_normal_bounds_when_moved_to_another_monitor() {
        let m1 = mon(0, 0, 1920, 1080, 1040, 1.0, true);
        let m2 = mon(1920, 0, 2560, 1440, 1392, 1.25, false);
        let monitors = vec![m1.clone(), m2.clone()];

        // Normal rect was on monitor 1, then user moved maximized window to monitor 2 via Win+Shift+Right
        let mut state = SavedWindowState::new(100, 100, 1200, 800, 1.0, true);
        reanchor_normal_state_to_monitor(&mut state, &m2, &monitors);

        // Logical 1200x800 scaled to 1.25 => 1500x1000, centered on monitor 2 work area
        assert_eq!(state.width, 1500);
        assert_eq!(state.height, 1000);
        assert_eq!(state.x, 1920 + (2560 - 1500) / 2);
        assert_eq!(state.y, (1392 - 1000) / 2);
        assert!(state.maximized);

        // Calling again on the same monitor is a no-op
        let snapshot = state.clone();
        reanchor_normal_state_to_monitor(&mut state, &m2, &monitors);
        assert_eq!(state, snapshot);
    }

    #[test]
    fn atomic_save_and_load_roundtrip_and_corrupt_file_fallback() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(WINDOW_STATE_FILE);
        assert!(load_saved_window_state(dir.path()).is_none());

        let state = SavedWindowState::new(-1400, 120, 1320, 860, 1.25, true);
        save_window_state_atomic(&path, &state).unwrap();
        let loaded = load_saved_window_state(dir.path()).expect("should load saved state");
        assert_eq!(loaded, state);

        // Corrupt JSON gracefully returns None
        fs::write(&path, b"{not valid json").unwrap();
        assert!(load_saved_window_state(dir.path()).is_none());

        // Out-of-range minimized sentinel (-32000, -32000, 0x0) is rejected
        fs::write(
            &path,
            br#"{"version":1,"x":-32000,"y":-32000,"width":0,"height":0,"scaleFactor":1.0,"maximized":false}"#,
        )
        .unwrap();
        assert!(load_saved_window_state(dir.path()).is_none());
    }

    #[test]
    fn controller_flushes_dirty_state_and_skips_redundant_writes() {
        let dir = TempDir::new().unwrap();
        let initial = SavedWindowState::new(2200, 140, 1440, 920, 1.25, false);
        let ctrl = WindowStateController::new(dir.path(), Some(initial.clone()), false);

        // Flush writes initial unpersisted state to disk
        ctrl.flush_now();
        let loaded = load_saved_window_state(dir.path()).expect("should persist on flush");
        assert_eq!(loaded, initial);

        // Second flush is a no-op because state is already persisted
        let meta_before = fs::metadata(dir.path().join(WINDOW_STATE_FILE))
            .unwrap()
            .modified()
            .unwrap();
        ctrl.flush_now();
        let meta_after = fs::metadata(dir.path().join(WINDOW_STATE_FILE))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(meta_before, meta_after);
    }
}
