mod assets;
mod capture;
mod commands;
mod config;
mod download;
mod error;
mod local_llm;
mod logging;
mod mouse_hook;
mod native_overlay;
mod native_radial;
mod native_toolbar;
mod native_trigger;
mod ocr;
mod perf;
mod providers;
mod security;
mod shortcuts;
mod sync_crypto;
mod tray;
mod updater;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tokio::sync::Notify;

use commands::AppState;
use config::SelectionMode;
use local_llm::LocalLlmManager;
use ocr::rapid::RapidOcrManager;

fn spawn_clipboard_watcher(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last_emitted: Option<(String, std::time::Instant)> = None;
        let notify = {
            let state = app.state::<AppState>();
            state
                .last_clipboard_seq
                .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);
            Arc::clone(&state.clipboard_watch_notify)
        };

        loop {
            let watch_enabled = app
                .state::<AppState>()
                .config
                .lock()
                .map(|c| c.clipboard_watch)
                .unwrap_or(false);

            if !watch_enabled {
                // Zero-CPU sleep until user enables clipboard_watch in settings
                notify.notified().await;
                let state = app.state::<AppState>();
                state
                    .last_clipboard_seq
                    .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);
                continue;
            }

            tokio::time::sleep(Duration::from_millis(350)).await;

            let state = app.state::<AppState>();
            if state.clipboard_suppress_count.load(Ordering::SeqCst) > 0 {
                continue;
            }

            let seq = capture::get_clipboard_sequence_number();
            if seq == state.last_clipboard_seq.load(Ordering::SeqCst) {
                continue;
            }
            // Re-check suppress counter after reading seq to eliminate TOCTOU with our own writes
            if state.clipboard_suppress_count.load(Ordering::SeqCst) > 0 {
                continue;
            }

            // Read clipboard off async worker with brief retries in case source app hasn't called CloseClipboard()
            let app_read = app.clone();
            let read_res = tokio::task::spawn_blocking(move || {
                for attempt in 0..3 {
                    match app_read.clipboard().read_text() {
                        Ok(txt) => return Some(txt),
                        Err(_) if attempt < 2 => std::thread::sleep(Duration::from_millis(20)),
                        Err(_) => return None,
                    }
                }
                None
            })
            .await
            .ok()
            .flatten();

            // Re-check suppress counter in case our own write occurred during the read
            if state.clipboard_suppress_count.load(Ordering::SeqCst) > 0 {
                continue;
            }
            state.last_clipboard_seq.store(seq, Ordering::SeqCst);

            if let Some(text) = read_res {
                let trimmed = text.trim();
                // Skip empty or overly huge text (>20k chars) to avoid accidental freezes
                if trimmed.is_empty() || trimmed.chars().count() > 20_000 {
                    continue;
                }
                let is_dup_recent = last_emitted
                    .as_ref()
                    .map(|(prev, at)| prev == trimmed && at.elapsed() < Duration::from_secs(2))
                    .unwrap_or(false);
                if !is_dup_recent {
                    let payload = trimmed.to_string();
                    last_emitted = Some((payload.clone(), std::time::Instant::now()));
                    let app_show = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        commands::show_main_window(&app_show);
                    });
                    let _ = app.emit("yida:incoming-text", payload);
                }
            }
        }
    });
}

fn spawn_idle_watchdog(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let app_bg = app.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let state = app_bg.state::<AppState>();
                state.local_llm.stop_if_idle(&app_bg);
                state.rapid_ocr.stop_if_idle(&app_bg);
            })
            .await;
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Cold-start mark: process entry -> end of setup (see perf.rs).
    let cold_start = std::time::Instant::now();
    // Best-effort early init so a panic during builder/setup is still
    // logged; setup re-inits with Tauri's authoritative app-data path.
    if let Some(dir) = logging::default_log_dir() {
        logging::init(dir);
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            logging::info("app.second_instance", &[]);
            if args.iter().any(|a| a == "--silent") {
                return;
            }
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                commands::show_main_window(&handle);
            });
        }))
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            // Rename migration (SnapTrans -> Yida) must run before
            // logging/config touch the new identifier's directory.
            config::migrate_legacy_app_data(app.handle());
            if let Ok(data_dir) = app.path().app_data_dir() {
                logging::init(data_dir.join("logs"));
            }
            let silent_boot = std::env::args().any(|a| a == "--silent");
            logging::info(
                "app.start",
                &[
                    ("version", env!("CARGO_PKG_VERSION")),
                    ("os", std::env::consts::OS),
                    ("arch", std::env::consts::ARCH),
                    ("silent", if silent_boot { "true" } else { "false" }),
                ],
            );
            let loaded = config::load_config(app.handle());
            let initial_shortcuts = loaded.shortcuts.clone();
            let initial_theme = loaded.theme_mode.clone();
            let initial_launch_at_startup = loaded.launch_at_startup;
            let initial_hook_enabled = loaded.mouse_selection_translate
                && loaded.selection_mode != SelectionMode::ShortcutOnly;

            app.manage(AppState {
                config: Mutex::new(loaded),
                pinned: Mutex::new(false),
                clipboard_suppress_count: AtomicUsize::new(0),
                capture_selection_in_flight: AtomicBool::new(false),
                last_clipboard_seq: AtomicU32::new(capture::get_clipboard_sequence_number()),
                last_shown_ms: AtomicU64::new(0),
                auto_hide_suspended: AtomicBool::new(false),
                active_translation: Mutex::new(None),
                badge_anchor: Mutex::new(None),
                badge_generation: AtomicU64::new(0),
                trigger_visible: AtomicBool::new(false),
                trigger_hover_paused: AtomicBool::new(false),
                trigger_rect: Mutex::new((0, 0, 0, 0)),
                radial_anchor: Mutex::new(None),
                radial_generation: AtomicU64::new(0),
                radial_visible: AtomicBool::new(false),
                radial_hover_paused: AtomicBool::new(false),
                radial_rect: Mutex::new((0, 0, 0, 0)),
                toolbar_anchor: Mutex::new(None),
                toolbar_generation: AtomicU64::new(0),
                toolbar_visible: AtomicBool::new(false),
                toolbar_hover_paused: AtomicBool::new(false),
                toolbar_rect: Mutex::new((0, 0, 0, 0)),
                overlay_visible: AtomicBool::new(false),
                overlay_opening: AtomicBool::new(false),
                shortcuts_suspended: AtomicBool::new(false),
                updating: AtomicBool::new(false),
                tray_toggle_sel_item: Mutex::new(None),
                clipboard_watch_notify: Arc::new(Notify::new()),
                local_llm: LocalLlmManager::default(),
                rapid_ocr: RapidOcrManager::default(),
            });

            tray::setup_tray(app.handle())?;
            commands::apply_window_theme(app.handle(), &initial_theme);

            if initial_launch_at_startup {
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = security::sync_launch_at_startup(true);
                });
            }

            let _ = shortcuts::reload_shortcuts(app.handle(), &initial_shortcuts);
            capture::uia::warm_up();
            spawn_clipboard_watcher(app.handle().clone());
            spawn_idle_watchdog(app.handle().clone());
            // Opt-in GitHub config auto-pull (no-op unless enabled
            // with a remembered password); failures only log.
            commands::spawn_sync_auto_pull(app.handle().clone());
            mouse_hook::start_mouse_selection_hook(app.handle().clone(), initial_hook_enabled);

            // Show main window immediately unless launched with `--silent` (Windows autostart)
            if !silent_boot {
                commands::show_main_window(app.handle());
            }

            // Main window lifecycle: hide to tray on Alt+F4 / close button, and auto-hide on blur
            if let Some(main_win) = app.get_webview_window("main") {
                let win_handle = main_win.clone();
                let app_handle = app.handle().clone();
                main_win.on_window_event(move |event| match event {
                    WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        let _ = win_handle.hide();
                    }
                    WindowEvent::Focused(false) => {
                        let state = app_handle.state::<AppState>();
                        if state.auto_hide_suspended.load(Ordering::SeqCst) {
                            return;
                        }
                        let elapsed = commands::now_ms()
                            .saturating_sub(state.last_shown_ms.load(Ordering::SeqCst));
                        if elapsed < 350 {
                            return;
                        }
                        let pinned = state.pinned.lock().map(|p| *p).unwrap_or(false);
                        let auto_hide = state
                            .config
                            .lock()
                            .map(|c| c.auto_hide_on_blur)
                            .unwrap_or(true);
                        if !pinned && auto_hide {
                            let _ = win_handle.hide();
                        }
                    }
                    _ => {}
                });
            }

            perf::record("cold_start", cold_start);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_config,
            commands::save_config,
            commands::suspend_shortcuts,
            commands::resume_shortcuts,
            commands::set_window_pinned,
            commands::set_auto_hide_suspended,
            commands::hide_main_window,
            commands::write_clipboard_text,
            commands::paste_text_to_active_window,
            commands::open_screenshot_overlay,
            commands::close_screenshot_overlay,
            commands::capture_selection_text,
            commands::trigger_selection_from_badge,
            commands::set_trigger_hover_paused,
            commands::cancel_translation,
            commands::translate_text_stream,
            commands::refine_translation_stream,
            commands::run_action_stream,
            commands::test_provider_connection,
            commands::check_update,
            commands::download_and_install_update,
            commands::get_local_llm_status,
            commands::install_local_hunyuan,
            commands::start_local_hunyuan,
            commands::stop_local_hunyuan,
            commands::delete_local_hunyuan_model,
            commands::get_rapid_ocr_status,
            commands::install_rapid_ocr,
            commands::stop_rapid_ocr,
            commands::delete_rapid_ocr,
            commands::test_remote_ocr,
            commands::export_diagnostics,
            commands::sync_upload,
            commands::sync_download,
            commands::sync_status,
            commands::github_login_start,
            commands::github_login_poll,
            commands::github_login_cancel,
            commands::github_logout,
            commands::open_github_device_page,
            perf::record_perf_sample,
            commands::ocr_image_base64,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Yida");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            logging::info("app.exit", &[]);
            mouse_hook::set_mouse_hook_enabled(app_handle.clone(), false);
            shortcuts::unregister_all_shortcuts(app_handle);
            commands::destroy_trigger_window(app_handle);
            commands::destroy_radial_window(app_handle);
            commands::destroy_toolbar_window(app_handle);
            commands::destroy_overlay_window(app_handle);
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.local_llm.stop();
                state.rapid_ocr.stop();
            }
        }
    });
}
