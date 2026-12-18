use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_clipboard_manager::ClipboardExt;

use super::{AppState, ClipboardSuppressGuard};
use crate::capture;

/// Writes text to clipboard while syncing `last_clipboard_seq` so the clipboard watcher never self-triggers.
#[tauri::command]
pub fn write_clipboard_text(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
) -> Result<(), String> {
    let _guard = ClipboardSuppressGuard::enter(&state.clipboard_suppress_count);
    app.clipboard()
        .write_text(text)
        .map_err(|e| format!("写入剪贴板失败: {e}"))?;
    state
        .last_clipboard_seq
        .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);
    Ok(())
}

/// Copies translated text, hides main window to return focus to previous app, injects Ctrl+V,
/// and restores previous clipboard text cleanly.
#[tauri::command]
pub async fn paste_text_to_active_window(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let _guard = ClipboardSuppressGuard::enter(&state.clipboard_suppress_count);
    let previous_snapshot = tokio::task::spawn_blocking(capture::clipboard::snapshot)
        .await
        .unwrap_or_default();
    let previous_text = if previous_snapshot.is_empty() {
        app.clipboard().read_text().ok()
    } else {
        None
    };

    app.clipboard()
        .write_text(text)
        .map_err(|e| format!("写入剪贴板失败: {e}"))?;
    state
        .last_clipboard_seq
        .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);

    // Wait for main window hide on main thread so focus actually returns to the target app
    let (hide_tx, hide_rx) = tokio::sync::oneshot::channel::<()>();
    let app_hide = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = app_hide.get_webview_window("main") {
            let _ = window.hide();
        }
        let _ = hide_tx.send(());
    });
    let _ = hide_rx.await;

    // Poll briefly until foreground is no longer SnapTrans (up to 150ms)
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(15)).await;
        if !capture::is_foreground_our_process() {
            break;
        }
    }

    let paste_res = tokio::task::spawn_blocking(capture::simulate_paste_shortcut)
        .await
        .map_err(|e| format!("回填任务异常: {e}"))?;

    if let Err(err) = paste_res {
        // Keep translated text in clipboard on UIPI failure so user can press Ctrl+V manually
        return Err(format!("{err}，译文已复制到剪贴板，请手动 Ctrl+V 粘贴"));
    }

    // Restore original clipboard (all formats including images/HTML/files) after target app processes Ctrl+V
    tokio::time::sleep(Duration::from_millis(150)).await;
    if !previous_snapshot.is_empty() {
        let _ = tokio::task::spawn_blocking(move || capture::clipboard::restore(&previous_snapshot))
            .await;
    } else if let Some(prev) = previous_text {
        let _ = app.clipboard().write_text(prev);
    }
    state
        .last_clipboard_seq
        .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);

    Ok(())
}
