mod capture;
mod commands;
mod config;
mod ocr;
mod providers;
mod shortcuts;
mod tray;
mod updater;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{Emitter, Manager, WindowEvent};
use tauri_plugin_clipboard_manager::ClipboardExt;

use commands::AppState;

fn spawn_clipboard_watcher(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last_seq = capture::get_clipboard_sequence_number();
        let mut last_text = String::new();

        loop {
            tokio::time::sleep(Duration::from_millis(350)).await;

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
                    commands::show_main_window(&app);
                    let _ = app.emit("snaptrans:incoming-text", last_text.clone());
                }
            }
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            let loaded = config::load_config(app.handle());
            let initial_shortcuts = loaded.shortcuts.clone();

            app.manage(AppState {
                config: Mutex::new(loaded),
                pinned: Mutex::new(false),
                captured_screen: Mutex::new(None),
                suppress_clipboard_watch: AtomicBool::new(false),
            });

            tray::setup_tray(app.handle())?;

            let _ = shortcuts::reload_shortcuts(app.handle(), &initial_shortcuts);
            spawn_clipboard_watcher(app.handle().clone());

            // Auto-hide main window on blur when not pinned
            if let Some(main_win) = app.get_webview_window("main") {
                let win_handle = main_win.clone();
                let app_handle = app.handle().clone();
                main_win.on_window_event(move |event| {
                    if let WindowEvent::Focused(false) = event {
                        let state = app_handle.state::<AppState>();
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
            commands::capture_and_ocr,
            commands::capture_selection_text,
            commands::translate_text_stream,
            commands::check_update,
            commands::download_and_install_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running SnapTrans");
}
