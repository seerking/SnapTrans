use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::commands;
use crate::config::ShortcutConfig;

pub fn unregister_all_shortcuts(app: &AppHandle) {
    let _ = app.global_shortcut().unregister_all();
}

/// Unregisters existing global shortcuts and registers the new set safely.
/// All handlers dispatch work asynchronously to avoid deadlocking the Windows WebView2 UI thread.
pub fn reload_shortcuts(app: &AppHandle, shortcuts: &ShortcutConfig) -> Result<(), String> {
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();

    let toggle_key = shortcuts.toggle_window.trim().to_string();
    let screenshot_key = shortcuts.screenshot.trim().to_string();
    let selection_key = shortcuts.selection.trim().to_string();

    let mut errors = Vec::new();

    if !toggle_key.is_empty() {
        if let Err(e) = gs.on_shortcut(toggle_key.as_str(), |app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || {
                    commands::toggle_main_window(&handle);
                });
            }
        }) {
            errors.push(format!("呼出窗口快捷键「{toggle_key}」: {e}"));
        }
    }

    if !screenshot_key.is_empty() {
        if let Err(e) = gs.on_shortcut(screenshot_key.as_str(), |app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = commands::open_screenshot_overlay(handle).await;
                });
            }
        }) {
            errors.push(format!("截图快捷键「{screenshot_key}」: {e}"));
        }
    }

    if !selection_key.is_empty() {
        if let Err(e) = gs.on_shortcut(selection_key.as_str(), |app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(err) = commands::capture_selection_text(handle.clone()).await {
                        let show_handle = handle.clone();
                        let _ = handle.run_on_main_thread(move || {
                            commands::show_main_window(&show_handle);
                        });
                        let _ = tauri::Emitter::emit(&handle, "snaptrans:error", err);
                    }
                });
            }
        }) {
            errors.push(format!("划词快捷键「{selection_key}」: {e}"));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("部分快捷键注册失败（可能被其他程序占用）：{}", errors.join("；")))
    }
}
