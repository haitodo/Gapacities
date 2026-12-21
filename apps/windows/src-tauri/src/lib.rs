pub use gapacities_core::{
    ast, backup, blob_store, capacities_import, cf_analytics, db, diagnostics, error, graph,
    image_sanitizer, models, pq_crypto, runtime, security, sync_engine, sync_primitives,
    vault_crypto, weblink, win_fs,
};

pub mod browser_clipper;
pub mod commands;
pub mod window_state;

#[cfg(test)]
mod integration_tests;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;
use serde_json::json;
use tauri::webview::NewWindowResponse;
use tauri::{DragDropEvent, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use url::Url;

use crate::commands::{
    AppState, BlobLeaseTracker, DropTicketStore, PendingExportStore, ReadPool, RuntimeInitState,
    VaultRuntime, WeblinkEnrichJobs,
};
use crate::error::AppError;
use crate::image_sanitizer::ScopedSanitizerPool;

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
            diagnostics::log_event("INFO", "app", "Starting Gapacities Storage Engine v2 runtime");

            let vault_dir = app_data_dir.join(vault_crypto::VAULT_V2_DIR_NAME);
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
            let sanitizer_pool: Arc<ScopedSanitizerPool> = Arc::new(ScopedSanitizerPool::default());
            let drop_tickets: Arc<DropTicketStore> = Arc::new(DropTicketStore::default());
            let pending_exports: Arc<PendingExportStore> = Arc::new(PendingExportStore::default());
            let blob_leases: Arc<BlobLeaseTracker> = Arc::new(BlobLeaseTracker::default());
            let active_ingest_count: Arc<AtomicUsize> = Arc::new(AtomicUsize::new(0));
            let weblink_enrich_jobs: Arc<WeblinkEnrichJobs> =
                Arc::new(WeblinkEnrichJobs::default());
            let init_gate: Arc<(Mutex<RuntimeInitState>, Condvar)> =
                Arc::new((Mutex::new(RuntimeInitState::Initializing), Condvar::new()));
            let (tx_present, rx_present) = mpsc::channel();

            app.manage(AppState {
                app_data_dir: app_data_dir.clone(),
                vault_dir: vault_dir.clone(),
                inner: Arc::clone(&shared),
                read_pool: Arc::clone(&read_pool),
                sanitizer_pool: Arc::clone(&sanitizer_pool),
                drop_tickets: Arc::clone(&drop_tickets),
                pending_exports: Arc::clone(&pending_exports),
                blob_leases: Arc::clone(&blob_leases),
                active_ingest_count: Arc::clone(&active_ingest_count),
                weblink_enrich_jobs: Arc::clone(&weblink_enrich_jobs),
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
            // WebView2 user-data sits cleanly outside `vault-v2/` in `app_data_dir/webview`.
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
            let dd_shared = Arc::clone(&shared);
            let dd_tickets = Arc::clone(&drop_tickets);
            window.on_window_event(move |event| {
                ws_ctrl.on_window_event(&ws_win, event);
                if let WindowEvent::DragDrop(drag_ev) = event {
                    let scale = ws_win.scale_factor().unwrap_or(1.0).max(0.25);
                    match drag_ev {
                        DragDropEvent::Enter { paths, position } => {
                            let _ = ws_win.emit(
                                "vault:file-drag",
                                json!({
                                    "kind": "enter",
                                    "count": paths.len(),
                                    "logicalX": position.x / scale,
                                    "logicalY": position.y / scale,
                                }),
                            );
                        }
                        DragDropEvent::Over { position } => {
                            let _ = ws_win.emit(
                                "vault:file-drag",
                                json!({
                                    "kind": "over",
                                    "count": 0,
                                    "logicalX": position.x / scale,
                                    "logicalY": position.y / scale,
                                }),
                            );
                        }
                        DragDropEvent::Leave => {
                            let _ = ws_win.emit(
                                "vault:file-drag",
                                json!({
                                    "kind": "leave",
                                    "count": 0,
                                    "logicalX": 0.0,
                                    "logicalY": 0.0,
                                }),
                            );
                        }
                        DragDropEvent::Drop { paths, position } => {
                            if paths.is_empty() {
                                return;
                            }
                            let epoch_opt = dd_shared.lock().ok().and_then(|g| {
                                g.as_ref()
                                    .filter(|rt| !rt.crypto.is_locked())
                                    .map(|rt| rt.crypto.current_epoch())
                            });
                            if let Some(epoch) = epoch_opt
                                && let Some(payload) = dd_tickets.issue_ticket(
                                    epoch,
                                    paths,
                                    position.x / scale,
                                    position.y / scale,
                                )
                            {
                                let _ = ws_win.emit("vault:file-drop", payload);
                            }
                        }
                        _ => {}
                    }
                }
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
            // kill CDR workers, zeroize RAM keys, and notify the frontend even when untouched.
            let wd_shared = Arc::clone(&shared);
            let wd_pool = Arc::clone(&read_pool);
            let wd_san = Arc::clone(&sanitizer_pool);
            let wd_tickets = Arc::clone(&drop_tickets);
            let wd_exports = Arc::clone(&pending_exports);
            let wd_enrich = Arc::clone(&weblink_enrich_jobs);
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
                            wd_san.kill_all();
                            wd_tickets.clear();
                            wd_exports.clear();
                            wd_enrich.cancel_all();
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

            // Start local-only Windows Named Pipe server for the Gapacities Browser Clipper extension
            browser_clipper::start_pipe_server(browser_clipper::ClipperServerContext {
                app: app.handle().clone(),
                app_data_dir: app_data_dir.clone(),
                inner: Arc::clone(&shared),
                sanitizer_pool: Arc::clone(&sanitizer_pool),
                active_ingest_count: Arc::clone(&active_ingest_count),
                init_gate: Arc::clone(&init_gate),
            });

            // Non-blocking Background R2 Auto-Sync Coordinator:
            // - Debounces local edits (~3s quiet window) so rapid typing batches into a single encrypted pack
            // - Polls remote 1-RTT delta bundle every 30s while unlocked (and immediately upon unlock!)
            // - Never calls `touch_activity()` so auto-lock idle timers remain 100% accurate
            // - Exponentially backs off (`9s -> 18s -> 36s -> 72s`) when offline
            let sync_shared = Arc::clone(&shared);
            let sync_pool = Arc::clone(&read_pool);
            let sync_gate = Arc::clone(&init_gate);
            let sync_app = app.handle().clone();
            std::thread::spawn(move || {
                if commands::wait_for_runtime_init(&sync_gate).is_err() {
                    return;
                }
                let mut was_unlocked = false;
                let mut saw_pending_prev_tick = false;
                let mut last_pull_instant = std::time::Instant::now()
                    .checked_sub(Duration::from_secs(60))
                    .unwrap_or_else(std::time::Instant::now);
                let mut consecutive_failures: u32 = 0;

                loop {
                    std::thread::sleep(Duration::from_secs(3));

                    let probe = if let Ok(mut guard) = sync_shared.lock() {
                        if let Some(rt) = guard.as_mut() {
                            if rt.crypto.is_locked() {
                                was_unlocked = false;
                                saw_pending_prev_tick = false;
                                None
                            } else {
                                let auto_enabled: bool = rt
                                    .db()
                                    .ok()
                                    .and_then(|db| {
                                        db.conn
                                            .query_row(
                                                "SELECT value_json FROM app_settings WHERE key = 'syncAutoEnabled'",
                                                [],
                                                |r| r.get::<_, String>(0),
                                            )
                                            .ok()
                                    })
                                    .and_then(|raw| serde_json::from_str::<bool>(&raw).ok())
                                    .unwrap_or(true);
                                if !auto_enabled {
                                    None
                                } else if let Ok(st) = sync_engine::get_sync_status(rt) {
                                    if st.initialized && !st.worker_endpoint.trim().is_empty() {
                                        if let Some(q) = st.quarantined_reason {
                                            let _ = sync_app.emit(
                                                "vault:sync-state",
                                                json!({ "phase": "quarantined", "error": q }),
                                            );
                                            None
                                        } else {
                                            let just_unlocked = !was_unlocked;
                                            was_unlocked = true;
                                            let quota_paused = st.quota_paused_reason.is_some();
                                            Some((
                                                st.worker_endpoint,
                                                st.pending_outbox_ops,
                                                just_unlocked,
                                                quota_paused,
                                            ))
                                        }
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            }
                        } else {
                            break;
                        }
                    } else {
                        break;
                    };

                    let Some((endpoint, pending_ops, just_unlocked, quota_paused)) = probe else {
                        continue;
                    };

                    let backoff_secs = if consecutive_failures == 0 {
                        0u64
                    } else {
                        (9u64 << (consecutive_failures.min(4) - 1)).min(75)
                    };
                    let elapsed_secs = last_pull_instant.elapsed().as_secs();
                    if consecutive_failures > 0 && elapsed_secs < backoff_secs && !just_unlocked {
                        continue;
                    }

                    // Debounce local edits by 1 tick (~3s) so rapid typing coalesces cleanly;
                    // suppress automatic push triggers while the R2 90% hard brake is active.
                    let should_push = if pending_ops > 0 && !quota_paused {
                        if saw_pending_prev_tick || just_unlocked {
                            saw_pending_prev_tick = false;
                            true
                        } else {
                            saw_pending_prev_tick = true;
                            false
                        }
                    } else {
                        saw_pending_prev_tick = false;
                        false
                    };

                    let should_periodic_pull = just_unlocked || elapsed_secs >= 30;
                    if !should_push && !should_periodic_pull {
                        continue;
                    }

                    let Ok(transport) = sync_engine::WorkerHttpTransport::new(&endpoint) else {
                        continue;
                    };
                    let _ = sync_app.emit(
                        "vault:sync-state",
                        json!({ "phase": "syncing", "pendingOps": pending_ops }),
                    );

                    match sync_engine::sync_now_shared(
                        &sync_shared,
                        &transport,
                        sync_engine::BlobSyncPolicy::EagerAll,
                    ) {
                        Ok(rep) => {
                            consecutive_failures = 0;
                            last_pull_instant = std::time::Instant::now();
                            if rep.pulled_commits > 0
                                || rep.applied_normal_ops > 0
                                || rep.applied_confidential_ops > 0
                            {
                                if let Ok(mut rp) = sync_pool.lock() {
                                    rp.clear();
                                }
                            }
                            let rem_pending = sync_shared
                                .lock()
                                .ok()
                                .and_then(|mut g| {
                                    g.as_mut().and_then(|rt| sync_engine::get_sync_status(rt).ok())
                                })
                                .map(|s| s.pending_outbox_ops)
                                .unwrap_or(0);
                            let _ = sync_app.emit(
                                "vault:sync-state",
                                json!({
                                    "phase": "synced",
                                    "headSeq": rep.head_seq,
                                    "pendingOps": rem_pending,
                                    "pulledCommits": rep.pulled_commits,
                                    "conflictBackupsCreated": rep.conflict_backups_created,
                                    "quotaPausedReason": rep.quota_paused_reason,
                                }),
                            );
                        }
                        Err(AppError::VaultLocked) => {
                            was_unlocked = false;
                        }
                        Err(err) => {
                            consecutive_failures = consecutive_failures.saturating_add(1);
                            last_pull_instant = std::time::Instant::now();
                            let _ = sync_app.emit(
                                "vault:sync-state",
                                json!({
                                    "phase": "offline",
                                    "pendingOps": pending_ops,
                                    "error": err.to_string(),
                                }),
                            );
                        }
                    }
                }
            });

            // Defer automatic 12-hour encrypted safety snapshot by 5s and run on a detached read-only connection
            let snap_shared = Arc::clone(&shared);
            let snap_gate = Arc::clone(&init_gate);
            let snap_ingest = Arc::clone(&active_ingest_count);
            tauri::async_runtime::spawn_blocking(move || {
                std::thread::sleep(Duration::from_secs(5));
                if commands::wait_for_runtime_init(&snap_gate).is_err() {
                    return;
                }
                if snap_ingest.load(Ordering::SeqCst) > 0 {
                    return;
                }
                let params = snap_shared.lock().ok().and_then(|guard| {
                    guard
                        .as_ref()
                        .and_then(|rt| rt.detached_auto_snapshot_params())
                });
                if let Some((vdir, active_gen, db_path, gen_key, vmk, subkeys)) = params {
                    let _ = backup::create_atomic_snapshot_detached(
                        &vdir,
                        &active_gen,
                        &db_path,
                        &gen_key,
                        &vmk,
                        Some(&subkeys),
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
            commands::get_space_deletion_summary,
            commands::delete_space,
            commands::upsert_object_type,
            commands::delete_object_type,
            commands::reorder_object_types,
            commands::list_objects,
            commands::get_object_detail,
            commands::create_object,
            commands::preview_object_draft,
            commands::update_object_meta,
            commands::duplicate_object,
            commands::save_object_blocks,
            commands::set_object_confidential,
            commands::soft_delete_object,
            commands::restore_object,
            commands::purge_object,
            commands::list_object_revisions,
            commands::restore_object_revision,
            commands::dismiss_conflict_revisions,
            commands::list_templates,
            commands::get_template,
            commands::upsert_template,
            commands::update_template_meta,
            commands::save_template_blocks,
            commands::duplicate_template,
            commands::set_default_template,
            commands::delete_template,
            commands::save_object_as_template,
            commands::create_object_from_template,
            commands::apply_template_to_object,
            commands::expand_template_for_editor,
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
            commands::find_weblinks_by_url,
            commands::get_browser_extension_status,
            commands::register_browser_extension,
            commands::unregister_browser_extension,
            commands::open_browser_extension_folder,
            commands::pick_and_store_image,
            commands::get_image_asset,
            commands::get_image_binary,
            commands::store_image_bytes,
            commands::pick_and_ingest_files,
            commands::ingest_dropped_files,
            commands::store_clipboard_image,
            commands::get_scoped_image_binary,
            commands::get_text_file_preview,
            commands::export_file_asset_dialog,
            commands::rename_file_asset,
            commands::search_reusable_file_assets,
            commands::promote_asset_to_file_object,
            commands::fetch_url_metadata,
            commands::enrich_space_weblinks,
            commands::cancel_weblink_enrichment,
            commands::open_external_url,
            commands::get_vault_health,
            commands::create_snapshot,
            commands::list_snapshots,
            commands::restore_snapshot,
            commands::purge_old_snapshots_and_gc,
            commands::export_encrypted_backup_dialog,
            commands::import_encrypted_backup_dialog,
            commands::export_markdown_dialog,
            commands::import_markdown_or_json_dialog,
            commands::import_capacities_dialog,
            commands::ping_sync_worker,
            commands::get_sync_status,
            commands::init_sync_genesis,
            commands::create_sync_pairing_invite,
            commands::poll_sync_pairing_join,
            commands::approve_sync_pairing_join,
            commands::prepare_sync_pairing_join,
            commands::complete_sync_pairing_join,
            commands::revoke_sync_member,
            commands::recover_sync_from_shamir,
            commands::run_sync_now,
            commands::get_cloudflare_monitor_config,
            commands::save_cloudflare_monitor_config,
            commands::get_cached_cloudflare_usage_report,
            commands::get_cloudflare_usage_report,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Gapacities");
}
