mod capture;
mod commands;
mod config;
mod local_llm;
mod mouse_hook;
mod ocr;
mod providers;
mod shortcuts;
mod tray;
mod updater;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_clipboard_manager::ClipboardExt;

use commands::AppState;
use local_llm::LocalLlmManager;

fn spawn_clipboard_watcher(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last_seq = capture::get_clipboard_sequence_number();
        let mut last_text = String::new();

        loop {
            tokio::time::sleep(Duration::from_millis(300)).await;

            let seq = capture::get_clipboard_sequence_number();
            if seq == last_seq {
                continue;
            }
            last_seq = seq;

            let state = app.state::<AppState>();
            if state.suppress_clipboard_watch.load(Ordering::SeqCst) {
                continue;
            }

            let watch_enabled = state
                .config
                .lock()
                .map(|c| c.clipboard_watch)
                .unwrap_or(false);
            if !watch_enabled {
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
        .setup(|app| {
            let loaded = config::load_config(app.handle());
            let initial_shortcuts = loaded.shortcuts.clone();

            app.manage(AppState {
                config: Mutex::new(loaded),
                pinned: Mutex::new(false),
                captured_screen: Mutex::new(None),
                captured_bmp: Mutex::new(None),
                suppress_clipboard_watch: AtomicBool::new(false),
                last_shown_ms: AtomicU64::new(0),
                local_llm: LocalLlmManager::default(),
            });

            tray::setup_tray(app.handle())?;

            let _ = shortcuts::reload_shortcuts(app.handle(), &initial_shortcuts);
            spawn_clipboard_watcher(app.handle().clone());
            mouse_hook::start_mouse_selection_hook(app.handle().clone());
            commands::prewarm_overlay_window(app.handle().clone());

            // Auto-hide main window on blur when not pinned, with 350ms grace period after show()
            if let Some(main_win) = app.get_webview_window("main") {
                let win_handle = main_win.clone();
                let app_handle = app.handle().clone();
                main_win.on_window_event(move |event| {
                    if let WindowEvent::Focused(false) = event {
                        let state = app_handle.state::<AppState>();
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
            commands::hide_main_window,
            commands::open_screenshot_overlay,
            commands::close_screenshot_overlay,
            commands::get_screenshot_bmp,
            commands::capture_and_ocr,
            commands::capture_selection_text,
            commands::translate_text_stream,
            commands::check_update,
            commands::download_and_install_update,
            commands::get_local_llm_status,
            commands::install_local_hunyuan,
            commands::start_local_hunyuan,
            commands::stop_local_hunyuan,
            commands::delete_local_hunyuan_model,
        ])
        .build(tauri::generate_context!())
        .expect("error while building SnapTrans");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.local_llm.stop();
            }
        }
    });
}
