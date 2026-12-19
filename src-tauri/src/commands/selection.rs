use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;

use super::floating::{hide_radial_menu, hide_toolbar, hide_trigger_badge};
use super::window::show_main_window_at;
use super::{AppState, BoolResetGuard, ClipboardSuppressGuard};
use crate::capture;
use crate::config::QuickAction;

pub async fn capture_selection_text_inner(
    app: AppHandle,
    from_mouse_hook: bool,
    anchor: Option<(i32, i32)>,
) -> Result<String, String> {
    let state = app.state::<AppState>();
    if state
        .capture_selection_in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(String::new());
    }
    let _in_flight_guard = BoolResetGuard(&state.capture_selection_in_flight);
    let _suppress_guard = ClipboardSuppressGuard::enter(&state.clipboard_suppress_count);

    if from_mouse_hook {
        tokio::time::sleep(Duration::from_millis(35)).await;
    } else {
        let _ = tokio::task::spawn_blocking(|| capture::wait_for_modifiers_release(200)).await;
    }

    // Fast path: try Windows UI Automation first (zero clipboard mutation, detects password boxes).
    let uia_res = tokio::task::spawn_blocking(|| {
        capture::uia::read_selection(Duration::from_millis(300))
    })
    .await
    .unwrap_or(capture::uia::UiaReadResult::Unavailable);

    match uia_res {
        capture::uia::UiaReadResult::PasswordBlocked => {
            if from_mouse_hook {
                return Ok(String::new());
            }
            return Err("出于安全保护，不读取密码框内容".to_string());
        }
        capture::uia::UiaReadResult::Text(selected) => {
            let app_show = app.clone();
            let _ = app.run_on_main_thread(move || {
                show_main_window_at(&app_show, anchor);
            });
            let _ = app.emit("snaptrans:incoming-text", selected.clone());
            return Ok(selected);
        }
        capture::uia::UiaReadResult::Unavailable
        | capture::uia::UiaReadResult::EmptySelection => {}
    }

    // Fallback: snapshot all clipboard formats, inject Ctrl+C, read text, and restore full snapshot.
    let previous_snapshot = tokio::task::spawn_blocking(capture::clipboard::snapshot)
        .await
        .unwrap_or_default();
    let previous_text = if previous_snapshot.is_empty() {
        app.clipboard().read_text().ok()
    } else {
        None
    };
    let seq_before = capture::get_clipboard_sequence_number();

    let copy_res = tokio::task::spawn_blocking(capture::simulate_copy_shortcut).await;
    if let Ok(Err(err)) = copy_res {
        if from_mouse_hook {
            return Ok(String::new());
        }
        return Err(err);
    }

    let mut changed = false;
    for _ in 0..16 {
        tokio::time::sleep(Duration::from_millis(15)).await;
        if capture::get_clipboard_sequence_number() != seq_before {
            changed = true;
            break;
        }
    }

    if !changed {
        if from_mouse_hook {
            return Ok(String::new());
        }
        return Err("未检测到选中文本，请先划选文字再触发".to_string());
    }

    // Retry briefly in case target app hasn't called CloseClipboard() yet
    let mut selected = String::new();
    for _ in 0..3 {
        if let Ok(txt) = app.clipboard().read_text() {
            selected = txt;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    if !previous_snapshot.is_empty() {
        let _ =
            tokio::task::spawn_blocking(move || capture::clipboard::restore(&previous_snapshot))
                .await;
    } else if let Some(prev) = previous_text {
        let _ = app.clipboard().write_text(prev);
    }

    // Sync final sequence number so clipboard watcher never re-triggers on our restore write
    state
        .last_clipboard_seq
        .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);

    if !selected.trim().is_empty() {
        let app_show = app.clone();
        let _ = app.run_on_main_thread(move || {
            show_main_window_at(&app_show, anchor);
        });
        let _ = app.emit("snaptrans:incoming-text", selected.clone());
    }

    Ok(selected)
}

#[tauri::command]
pub async fn capture_selection_text(app: AppHandle) -> Result<String, String> {
    capture_selection_text_inner(app, false, None).await
}

pub async fn trigger_selection_from_badge_inner(app: AppHandle) -> Result<String, String> {
    hide_trigger_badge(&app);
    let anchor = app
        .try_state::<AppState>()
        .and_then(|s| s.badge_anchor.lock().ok().and_then(|g| *g));
    tokio::time::sleep(Duration::from_millis(20)).await;
    capture_selection_text_inner(app, true, anchor).await
}

#[tauri::command]
pub async fn trigger_selection_from_badge(app: AppHandle) -> Result<String, String> {
    trigger_selection_from_badge_inner(app).await
}

/// Captures the currently selected text (UIA first, then Ctrl+C with full-format clipboard restore)
/// WITHOUT showing the main window or emitting events.
async fn capture_selection_silent(app: &AppHandle) -> Result<String, String> {
    let state = app.state::<AppState>();
    if state
        .capture_selection_in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(String::new());
    }
    let _in_flight_guard = BoolResetGuard(&state.capture_selection_in_flight);
    let _suppress_guard = ClipboardSuppressGuard::enter(&state.clipboard_suppress_count);

    tokio::time::sleep(Duration::from_millis(25)).await;

    let uia_res = tokio::task::spawn_blocking(|| {
        capture::uia::read_selection(Duration::from_millis(300))
    })
    .await
    .unwrap_or(capture::uia::UiaReadResult::Unavailable);

    match uia_res {
        capture::uia::UiaReadResult::PasswordBlocked => {
            return Err("出于安全保护，不读取密码框内容".into());
        }
        capture::uia::UiaReadResult::Text(selected) => return Ok(selected),
        capture::uia::UiaReadResult::Unavailable
        | capture::uia::UiaReadResult::EmptySelection => {}
    }

    let previous_snapshot = tokio::task::spawn_blocking(capture::clipboard::snapshot)
        .await
        .unwrap_or_default();
    let previous_text = if previous_snapshot.is_empty() {
        app.clipboard().read_text().ok()
    } else {
        None
    };
    let seq_before = capture::get_clipboard_sequence_number();

    if let Ok(Err(err)) = tokio::task::spawn_blocking(capture::simulate_copy_shortcut).await {
        return Err(err);
    }

    let mut changed = false;
    for _ in 0..16 {
        tokio::time::sleep(Duration::from_millis(15)).await;
        if capture::get_clipboard_sequence_number() != seq_before {
            changed = true;
            break;
        }
    }
    if !changed {
        return Ok(String::new());
    }

    let mut selected = String::new();
    for _ in 0..3 {
        if let Ok(txt) = app.clipboard().read_text() {
            selected = txt;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    if !previous_snapshot.is_empty() {
        let _ =
            tokio::task::spawn_blocking(move || capture::clipboard::restore(&previous_snapshot))
                .await;
    } else if let Some(prev) = previous_text {
        let _ = app.clipboard().write_text(prev);
    }
    state
        .last_clipboard_seq
        .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);

    Ok(selected)
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct IncomingActionPayload {
    text: String,
    action: QuickAction,
}

pub async fn trigger_radial_action_inner(
    app: AppHandle,
    action: QuickAction,
) -> Result<(), String> {
    hide_radial_menu(&app);
    hide_toolbar(&app);
    // Radial and mini toolbar share this action path; anchor on whichever showed.
    let anchor = app.try_state::<AppState>().and_then(|s| {
        s.toolbar_anchor
            .lock()
            .ok()
            .and_then(|g| *g)
            .or_else(|| s.radial_anchor.lock().ok().and_then(|g| *g))
    });

    let selected = match capture_selection_silent(&app).await {
        Ok(s) if !s.trim().is_empty() => s,
        Ok(_) => return Ok(()),
        Err(err) => {
            let app_show = app.clone();
            let _ = app.run_on_main_thread(move || {
                show_main_window_at(&app_show, anchor);
            });
            let _ = app.emit("snaptrans:error", err);
            return Ok(());
        }
    };

    match action {
        QuickAction::Translate => {
            let app_show = app.clone();
            let _ = app.run_on_main_thread(move || {
                show_main_window_at(&app_show, anchor);
            });
            let _ = app.emit("snaptrans:incoming-text", selected);
        }
        QuickAction::Explain | QuickAction::Polish | QuickAction::Summarize => {
            let app_show = app.clone();
            let _ = app.run_on_main_thread(move || {
                show_main_window_at(&app_show, anchor);
            });
            let _ = app.emit(
                "snaptrans:incoming-action",
                IncomingActionPayload {
                    text: selected,
                    action,
                },
            );
        }
        QuickAction::Speak => {
            let _ = app.emit_to("main", "snaptrans:speak-text", selected);
        }
        QuickAction::Copy => {
            let state = app.state::<AppState>();
            let _guard = ClipboardSuppressGuard::enter(&state.clipboard_suppress_count);
            if let Err(err) = app.clipboard().write_text(selected) {
                let app_show = app.clone();
                let _ = app.run_on_main_thread(move || {
                    show_main_window_at(&app_show, anchor);
                });
                let _ = app.emit("snaptrans:error", format!("写入剪贴板失败: {err}"));
                return Ok(());
            }
            state
                .last_clipboard_seq
                .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);
        }
    }

    Ok(())
}
