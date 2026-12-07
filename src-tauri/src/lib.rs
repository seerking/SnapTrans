mod capture;
mod commands;
mod config;
mod ocr;
mod providers;
mod tray;

use std::sync::Mutex;
use tauri::{Manager, WindowEvent};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use commands::AppState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            let loaded = config::load_config(app.handle());
            let shortcuts = loaded.shortcuts.clone();

            app.manage(AppState {
                config: Mutex::new(loaded),
                pinned: Mutex::new(false),
            });

            tray::setup_tray(app.handle())?;

            // Register default global shortcuts
            let gs = app.global_shortcut();
            let toggle_key = shortcuts.toggle_window.clone();
            let screenshot_key = shortcuts.screenshot.clone();
            let selection_key = shortcuts.selection.clone();

            let _ = gs.on_shortcut(toggle_key.as_str(), |app, _shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    commands::toggle_main_window(app);
                }
            });

            let _ = gs.on_shortcut(screenshot_key.as_str(), |app, _shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    let _ = commands::open_screenshot_overlay_inner(app);
                }
            });

            let _ = gs.on_shortcut(selection_key.as_str(), |app, _shortcut, event| {
                if event.state == ShortcutState::Pressed {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = commands::capture_selection_text(handle).await;
                    });
                }
            });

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
            commands::set_window_pinned,
            commands::hide_main_window,
            commands::open_screenshot_overlay,
            commands::capture_and_ocr,
            commands::capture_selection_text,
            commands::translate_text_stream,
        ])
        .run(tauri::generate_context!())
        .expect("error while running SnapTrans");
}
