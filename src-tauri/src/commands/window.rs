use std::sync::atomic::Ordering;
use tauri::{AppHandle, Manager, PhysicalPosition, State};

use super::{now_ms, AppState};
use crate::capture;
use crate::config::ThemeMode;

pub fn show_main_window(app: &AppHandle) {
    show_main_window_at(app, None);
}

fn clamp_position_to_work_area(
    ax: i32,
    ay: i32,
    w: i32,
    h: i32,
) -> (i32, i32) {
    let (mut px, mut py) = (ax + 12, ay + 16);
    if let Some((left, top, right, bottom)) = capture::get_monitor_work_area_for_point(ax, ay) {
        if px + w > right - 8 {
            px = (right - w - 8).max(left + 8);
        }
        if py + h > bottom - 8 {
            py = (ay - h - 16).max(top + 8);
        }
        px = px.clamp(left + 8, (right - w - 8).max(left + 8));
        py = py.clamp(top + 8, (bottom - h - 8).max(top + 8));
    }
    (px, py)
}

/// Shows the main window, optionally anchoring near a physical screen point `(x, y)`
/// while clamping inside the monitor's work area. Respects pinned state (won't jump if pinned & visible).
pub fn show_main_window_at(app: &AppHandle, anchor: Option<(i32, i32)>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };

    let pinned = app
        .try_state::<AppState>()
        .and_then(|s| s.pinned.lock().ok().map(|p| *p))
        .unwrap_or(false);
    let already_visible = window.is_visible().unwrap_or(false);

    // Unminimize first so outer_size() reflects real restored dimensions
    let _ = window.unminimize();

    if let Some((ax, ay)) = anchor {
        if !(pinned && already_visible) {
            if let Ok(win_size) = window.outer_size() {
                let (px, py) = clamp_position_to_work_area(
                    ax,
                    ay,
                    win_size.width as i32,
                    win_size.height as i32,
                );
                let _ = window.set_position(PhysicalPosition::new(px, py));

                // Re-clamp once in case moving across mixed-DPI monitors triggered WM_DPICHANGED
                if let Ok(after_size) = window.outer_size() {
                    if after_size != win_size {
                        let (px2, py2) = clamp_position_to_work_area(
                            ax,
                            ay,
                            after_size.width as i32,
                            after_size.height as i32,
                        );
                        let _ = window.set_position(PhysicalPosition::new(px2, py2));
                    }
                }
            }
        }
    }

    if let Some(state) = app.try_state::<AppState>() {
        state.last_shown_ms.store(now_ms(), Ordering::SeqCst);
    }

    let _ = window.show();
    let _ = window.set_focus();
}

pub fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if window.is_visible().unwrap_or(false) {
            let _ = window.hide();
        } else {
            show_main_window(app);
        }
    }
}

pub fn apply_window_theme(app: &AppHandle, mode: &ThemeMode) {
    let target = match mode {
        ThemeMode::System => None,
        ThemeMode::Light => Some(tauri::Theme::Light),
        ThemeMode::Dark => Some(tauri::Theme::Dark),
    };
    let app_ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(window) = app_ui.get_webview_window("main") {
            let _ = window.set_theme(target);
        }
    });
}

#[tauri::command]
pub fn set_window_pinned(
    app: AppHandle,
    state: State<'_, AppState>,
    pinned: bool,
) -> Result<(), String> {
    if let Ok(mut guard) = state.pinned.lock() {
        *guard = pinned;
    }
    if let Some(window) = app.get_webview_window("main") {
        window
            .set_always_on_top(pinned)
            .map_err(|e| format!("设置置顶失败: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub fn set_auto_hide_suspended(state: State<'_, AppState>, suspended: bool) {
    state.auto_hide_suspended.store(suspended, Ordering::SeqCst);
}

#[tauri::command]
pub fn hide_main_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}
