pub mod backup;
pub mod blob_store;
pub mod commands;
pub mod db;
pub mod diagnostics;
pub mod error;
pub mod graph;
pub mod models;
pub mod security;
pub mod vault_crypto;
pub mod weblink;
pub mod window_state;

#[cfg(test)]
mod integration_tests;

use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;
use tauri::webview::NewWindowResponse;
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use url::Url;

use crate::commands::{AppState, ReadPool, RuntimeInitState, VaultRuntime};
use crate::error::AppError;

/// Strict WebView navigation allowlist: only permit the bundled local app origin
/// (or local Vite dev server in debug builds). Any external/file/javascript navigation is denied.
pub fn is_allowed_webview_url(url: &Url) -> bool {
    let scheme = url.scheme();
    let host = url.host_str().unwrap_or("");
    if scheme == "tauri" && host == "localhost" {
        return true;
    }
    if (scheme == "http" || scheme == "https") && host == "tauri.localhost" {
        return true;
    }
    #[cfg(debug_assertions)]
    {
        if scheme == "http"
            && (host == "127.0.0.1" || host == "localhost")
            && url.port() == Some(1420)
        {
            return true;
        }
    }
    false
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let app_data_dir = app
                .path()
                .app_local_data_dir()
                .expect("failed to resolve Windows LocalAppData directory");
            diagnostics::init(&app_data_dir.join("logs"));
            diagnostics::log_event("INFO", "app", "Starting Gapacities desktop runtime");

            let vault_dir = app_data_dir.join("vault");
            let webview_dir = app_data_dir.join("webview");
            let initial_bg = commands::read_saved_theme_color(&app_data_dir);

            let saved_window_state = window_state::load_saved_window_state(&app_data_dir);
            let available_monitors = window_state::collect_app_monitors(app);
            let restore_plan = saved_window_state
                .as_ref()
                .and_then(|s| window_state::resolve_restore_plan(s, &available_monitors));
            let initial_tracked_state = restore_plan
                .as_ref()
                .map(window_state::SavedWindowState::from_restore_plan);
            let already_persisted =
                initial_tracked_state.is_some() && initial_tracked_state == saved_window_state;
            let window_state_ctrl = window_state::WindowStateController::new(
                &app_data_dir,
                initial_tracked_state,
                already_persisted,
            );

            let shared: Arc<Mutex<Option<VaultRuntime>>> = Arc::new(Mutex::new(None));
            let read_pool: Arc<Mutex<ReadPool>> = Arc::new(Mutex::new(ReadPool::default()));
            let init_gate: Arc<(Mutex<RuntimeInitState>, Condvar)> =
                Arc::new((Mutex::new(RuntimeInitState::Initializing), Condvar::new()));
            let (tx_present, rx_present) = mpsc::channel();

            app.manage(AppState {
                app_data_dir: app_data_dir.clone(),
                vault_dir: vault_dir.clone(),
                inner: Arc::clone(&shared),
                read_pool: Arc::clone(&read_pool),
                init_gate: Arc::clone(&init_gate),
                first_presentation: Mutex::new(Some(tx_present)),
                window_state: Arc::clone(&window_state_ctrl),
            });

            // Open the encrypted vault in parallel with WebView2 creation so cold startup overlaps I/O and browser init
            let init_vault_dir = vault_dir.clone();
            let init_shared = Arc::clone(&shared);
            let init_gate_bg = Arc::clone(&init_gate);
            std::thread::spawn(move || match VaultRuntime::open(&init_vault_dir) {
                Ok(rt) => {
                    if let Ok(mut guard) = init_shared.lock() {
                        *guard = Some(rt);
                    }
                    let (lock, cvar) = &*init_gate_bg;
                    if let Ok(mut st) = lock.lock() {
                        *st = RuntimeInitState::Ready;
                    }
                    cvar.notify_all();
                }
                Err(AppError::Conflict(msg)) => {
                    diagnostics::log_event("WARN", "vault", "Single-instance lock conflict on startup");
                    rfd::MessageDialog::new()
                        .set_level(rfd::MessageLevel::Warning)
                        .set_title("Gapacities")
                        .set_description(&msg)
                        .show();
                    std::process::exit(0);
                }
                Err(err) => {
                    let msg = err.to_string();
                    diagnostics::log_event("ERROR", "vault", &format!("Vault init failed: {msg}"));
                    let (lock, cvar) = &*init_gate_bg;
                    if let Ok(mut st) = lock.lock() {
                        *st = RuntimeInitState::Failed(msg.clone());
                    }
                    cvar.notify_all();
                    rfd::MessageDialog::new()
                        .set_level(rfd::MessageLevel::Error)
                        .set_title("Gapacities — Vault Initialization Error")
                        .set_description(&msg)
                        .show();
                    std::process::exit(1);
                }
            });

            // Build hardened main WebView window cloaked with saved theme background (zero white flash).
            // WebView2 user-data sits cleanly outside `vault/` in `app_data_dir/webview`.
            let (initial_w, initial_h) = restore_plan
                .as_ref()
                .map(|p| p.initial_logical_size())
                .unwrap_or((
                    window_state::DEFAULT_LOGICAL_WIDTH,
                    window_state::DEFAULT_LOGICAL_HEIGHT,
                ));
            let mut builder =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("Gapacities")
                    .inner_size(initial_w, initial_h)
                    .min_inner_size(
                        window_state::MIN_LOGICAL_WIDTH,
                        window_state::MIN_LOGICAL_HEIGHT,
                    )
                    .resizable(true)
                    .decorations(false)
                    .transparent(false)
                    .visible(false)
                    .background_color(initial_bg)
                    .shadow(true)
                    .data_directory(webview_dir)
                    .browser_extensions_enabled(false)
                    .additional_browser_args("--disable-background-networking --disable-sync --disable-breakpad --disable-features=msEdgeSidebarV2,msEdgeShoppingAssistant,msEdgeTranslate,msEdgeAutofill")
                    .devtools(cfg!(debug_assertions))
                    .on_navigation(is_allowed_webview_url)
                    .on_new_window(|_url, _features| NewWindowResponse::Deny)
                    .on_download(|_webview, _event| false);
            if restore_plan.is_none() {
                builder = builder.center();
            }
            let window = builder.build()?;

            if let Some(plan) = restore_plan.as_ref() {
                window_state::apply_restore_plan_before_show(&window, plan);
            }

            let should_maximize = restore_plan.as_ref().is_some_and(|p| p.maximized);

            #[cfg(target_os = "windows")]
            {
                use windows_sys::Win32::Graphics::Dwm::{
                    DWMWA_CLOAK, DWMWA_TRANSITIONS_FORCEDISABLED,
                };
                commands::set_dwm_flag(&window, DWMWA_TRANSITIONS_FORCEDISABLED, true);
                let cloaked = commands::set_dwm_flag(&window, DWMWA_CLOAK, true);
                if cloaked {
                    let _ = window.show();
                    if let Some(plan) = restore_plan.as_ref() {
                        window_state::verify_restore_plan_after_show(&window, plan);
                    }
                }
                if should_maximize {
                    let _ = window.maximize();
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                if should_maximize {
                    let _ = window.maximize();
                }
            }

            if restore_plan.is_none() {
                window_state_ctrl.seed_from_window_if_empty(&window);
            }

            let ws_ctrl = Arc::clone(&window_state_ctrl);
            let ws_win = window.clone();
            window.on_window_event(move |event| {
                ws_ctrl.on_window_event(&ws_win, event);
            });

            // Failsafe: guarantee window reveal even if renderer fails to invoke `present_window`
            let failsafe_win = window.clone();
            std::thread::spawn(move || {
                if let Err(mpsc::RecvTimeoutError::Timeout) =
                    rx_present.recv_timeout(Duration::from_secs(6))
                {
                    let _ = commands::reveal_window(&failsafe_win);
                }
            });

            // Active idle-lock watchdog: wakes every 15s to close SQLite handles, purge read pool,
            // zeroize RAM keys, and notify the frontend even when the app sits completely untouched.
            let wd_shared = Arc::clone(&shared);
            let wd_pool = Arc::clone(&read_pool);
            let wd_gate = Arc::clone(&init_gate);
            let wd_app = app.handle().clone();
            std::thread::spawn(move || {
                if commands::wait_for_runtime_init(&wd_gate).is_err() {
                    return;
                }
                loop {
                    std::thread::sleep(Duration::from_secs(15));
                    let did_lock = if let Ok(mut guard) = wd_shared.lock() {
                        if let Some(rt) = guard.as_mut()
                            && rt.crypto.check_idle_lock()
                        {
                            rt.db = None;
                            if let Ok(mut rp) = wd_pool.lock() {
                                rp.clear();
                            }
                            true
                        } else {
                            false
                        }
                    } else {
                        break;
                    };
                    if did_lock {
                        diagnostics::log_event("INFO", "security", "Vault locked by idle watchdog");
                        let _ = wd_app.emit("vault:locked", ());
                    }
                }
            });

            // Defer automatic 12-hour encrypted safety snapshot by 5s and run on a detached read-only connection
            let snap_shared = Arc::clone(&shared);
            let snap_gate = Arc::clone(&init_gate);
            tauri::async_runtime::spawn_blocking(move || {
                std::thread::sleep(Duration::from_secs(5));
                if commands::wait_for_runtime_init(&snap_gate).is_err() {
                    return;
                }
                let params = snap_shared.lock().ok().and_then(|guard| {
                    guard
                        .as_ref()
                        .and_then(|rt| rt.detached_auto_snapshot_params())
                });
                if let Some((vdir, active_gen, db_path, gen_key, vmk)) = params {
                    let _ = backup::create_atomic_snapshot_detached(
                        &vdir,
                        &active_gen,
                        &db_path,
                        &gen_key,
                        &vmk,
                        "auto",
                    );
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::present_window,
            commands::set_window_theme,
            commands::boot_workspace,
            commands::get_security_status,
            commands::enable_passphrase,
            commands::change_passphrase,
            commands::generate_recovery_key,
            commands::recover_vault_with_key,
            commands::unlock_vault,
            commands::lock_vault,
            commands::disable_passphrase,
            commands::update_auto_lock_minutes,
            commands::set_app_setting,
            commands::update_object_type_ui_config,
            commands::update_object_type_layout,
            commands::get_bootstrap,
            commands::get_space_dashboard,
            commands::create_space,
            commands::update_space,
            commands::upsert_object_type,
            commands::delete_object_type,
            commands::list_objects,
            commands::get_object_detail,
            commands::create_object,
            commands::update_object_meta,
            commands::duplicate_object,
            commands::save_object_blocks,
            commands::set_object_confidential,
            commands::soft_delete_object,
            commands::restore_object,
            commands::purge_object,
            commands::list_object_revisions,
            commands::restore_object_revision,
            commands::list_templates,
            commands::upsert_template,
            commands::delete_template,
            commands::create_object_from_template,
            commands::search_objects,
            commands::get_or_create_daily_note,
            commands::get_calendar_range,
            commands::get_calendar_day,
            commands::list_tasks,
            commands::toggle_task,
            commands::create_tag,
            commands::update_tag,
            commands::merge_tags,
            commands::delete_tag,
            commands::create_collection,
            commands::delete_collection,
            commands::upsert_saved_query,
            commands::delete_saved_query,
            commands::get_graph,
            commands::pick_and_store_image,
            commands::get_image_asset,
            commands::get_image_binary,
            commands::store_image_bytes,
            commands::fetch_url_metadata,
            commands::open_external_url,
            commands::get_vault_health,
            commands::create_snapshot,
            commands::list_snapshots,
            commands::restore_snapshot,
            commands::export_encrypted_backup_dialog,
            commands::import_encrypted_backup_dialog,
            commands::export_markdown_dialog,
            commands::import_markdown_or_json_dialog,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Gapacities");
}
