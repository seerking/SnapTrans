mod capture;
mod commands;
mod config;
mod local_llm;
mod mouse_hook;
mod ocr;
mod providers;
mod security;
mod shortcuts;
mod tray;
mod updater;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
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
        let mut last_text = String::new();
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
            if state.suppress_clipboard_watch.load(Ordering::SeqCst) {
                continue;
            }

            let seq = capture::get_clipboard_sequence_number();
            let prev = state.last_clipboard_seq.swap(seq, Ordering::SeqCst);
            if seq == prev {
                continue;
            }

            if let Ok(text) = app.clipboard().read_text() {
                let trimmed = text.trim();
                if !trimmed.is_empty() && trimmed != last_text {
                    last_text = trimmed.to_string();
                    let app_show = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        commands::show_main_window(&app_show);
                    });
                    let _ = app.emit("snaptrans:incoming-text", last_text.clone());
                }
            }
        }
    });
}

fn spawn_idle_watchdog(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let state = app.state::<AppState>();
            state.local_llm.stop_if_idle(&app);
            state.rapid_ocr.stop_if_idle(&app);
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                commands::show_main_window(&handle);
            });
        }))
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let loaded = config::load_config(app.handle());
            let initial_shortcuts = loaded.shortcuts.clone();
            let initial_hook_enabled = loaded.mouse_selection_translate
                && loaded.selection_mode != SelectionMode::ShortcutOnly;
            let initial_badge_enabled =
                loaded.mouse_selection_translate && loaded.selection_mode == SelectionMode::Badge;

            app.manage(AppState {
                config: Mutex::new(loaded),
                pinned: Mutex::new(false),
                captured_screen: Mutex::new(None),
                suppress_clipboard_watch: AtomicBool::new(false),
                last_clipboard_seq: AtomicU32::new(capture::get_clipboard_sequence_number()),
                last_shown_ms: AtomicU64::new(0),
                auto_hide_suspended: AtomicBool::new(false),
                active_translation: Mutex::new(None),
                badge_anchor: Mutex::new(None),
                badge_generation: AtomicU64::new(0),
                trigger_visible: AtomicBool::new(false),
                trigger_rect: Mutex::new((0, 0, 0, 0)),
                overlay_visible: AtomicBool::new(false),
                overlay_opening: AtomicBool::new(false),
                shortcuts_suspended: AtomicBool::new(false),
                clipboard_watch_notify: Arc::new(Notify::new()),
                local_llm: LocalLlmManager::default(),
                rapid_ocr: RapidOcrManager::default(),
            });

            tray::setup_tray(app.handle())?;

            let _ = shortcuts::reload_shortcuts(app.handle(), &initial_shortcuts);
            spawn_clipboard_watcher(app.handle().clone());
            spawn_idle_watchdog(app.handle().clone());
            mouse_hook::start_mouse_selection_hook(app.handle().clone(), initial_hook_enabled);
            commands::prewarm_overlay_window(app.handle().clone());
            if initial_badge_enabled {
                commands::prewarm_trigger_window(app.handle().clone());
            }

            // Show main window immediately unless launched with `--silent` (Windows autostart)
            let silent_boot = std::env::args().any(|a| a == "--silent");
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
            commands::get_overlay_meta,
            commands::show_screenshot_overlay,
            commands::get_screenshot_bmp,
            commands::capture_and_ocr,
            commands::capture_selection_text,
            commands::trigger_selection_from_badge,
            commands::cancel_translation,
            commands::translate_text_stream,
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
        ])
        .build(tauri::generate_context!())
        .expect("error while building SnapTrans");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.local_llm.stop();
                state.rapid_ocr.stop();
            }
        }
    });
}
