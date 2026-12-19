use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

use super::AppState;
use crate::mouse_hook;

pub fn is_point_inside_trigger(app: &AppHandle, x: i32, y: i32) -> bool {
    let Some(state) = app.try_state::<AppState>() else {
        return false;
    };
    if !state.trigger_visible.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(rect) = state.trigger_rect.lock() else {
        return false;
    };
    let (left, top, right, bottom) = *rect;
    x >= left && x <= right && y >= top && y <= bottom
}

fn sync_floating_hook_flag(state: &AppState) {
    let any = state.trigger_visible.load(Ordering::Relaxed)
        || state.radial_visible.load(Ordering::Relaxed)
        || state.toolbar_visible.load(Ordering::Relaxed);
    mouse_hook::set_trigger_visible_flag(any);
}

pub fn hide_trigger_badge(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.trigger_hover_paused.store(false, Ordering::SeqCst);
    if !state.trigger_visible.swap(false, Ordering::SeqCst) {
        return;
    }
    sync_floating_hook_flag(&state);
    let _ = app.run_on_main_thread(|| {
        crate::native_trigger::hide_on_main_thread();
    });
}

/// Destroys the native Win32 trigger badge window when leaving Badge mode or exiting.
pub fn destroy_trigger_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.trigger_visible.store(false, Ordering::SeqCst);
        state.trigger_hover_paused.store(false, Ordering::SeqCst);
        sync_floating_hook_flag(&state);
    }
    let _ = app.run_on_main_thread(|| {
        crate::native_trigger::destroy_on_main_thread();
    });
}

fn schedule_trigger_auto_hide(app: AppHandle, gen: u64, delay_ms: u64) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if let Some(st) = app.try_state::<AppState>() {
            if st.badge_generation.load(Ordering::SeqCst) == gen
                && !st.trigger_hover_paused.load(Ordering::SeqCst)
            {
                hide_trigger_badge(&app);
            }
        }
    });
}

pub fn set_trigger_hover_paused_inner(app: &AppHandle, paused: bool) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.trigger_hover_paused.store(paused, Ordering::SeqCst);
    if !paused && state.trigger_visible.load(Ordering::SeqCst) {
        let gen = state.badge_generation.load(Ordering::SeqCst);
        schedule_trigger_auto_hide(app.clone(), gen, 900);
    }
}

/// Pauses/resumes the floating trigger badge auto-hide timer when user hovers over it.
#[tauri::command]
pub fn set_trigger_hover_paused(app: AppHandle, paused: bool) {
    set_trigger_hover_paused_inner(&app, paused);
}

/// Shows the 36x36 native Win32 floating icon near `(x, y)` without stealing focus or spawning WebView2.
pub fn show_trigger_badge_at(app: &AppHandle, x: i32, y: i32, selection_at: Option<Instant>) {
    hide_radial_menu(app);
    hide_toolbar(app);
    let state = app.state::<AppState>();
    if let Ok(mut guard) = state.badge_anchor.lock() {
        *guard = Some((x, y));
    };
    state.trigger_hover_paused.store(false, Ordering::SeqCst);
    let gen = state.badge_generation.fetch_add(1, Ordering::SeqCst) + 1;
    state.trigger_visible.store(true, Ordering::SeqCst);

    let app_ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        // Abort show if a hide or newer show already superseded this request before main-thread ran
        if let Some(st) = app_ui.try_state::<AppState>() {
            if !st.trigger_visible.load(Ordering::SeqCst)
                || st.badge_generation.load(Ordering::SeqCst) != gen
            {
                return;
            }
        }

        if let Some(actual_rect) = crate::native_trigger::show_at_on_main_thread(&app_ui, x, y) {
            if let Some(started) = selection_at {
                crate::perf::record("selection_to_badge", started);
            }
            if let Some(st) = app_ui.try_state::<AppState>() {
                if let Ok(mut rect) = st.trigger_rect.lock() {
                    *rect = actual_rect;
                }
                sync_floating_hook_flag(&st);
            }
        }
    });

    // Auto-hide badge after 3.2s if user ignores it (paused while hovered)
    schedule_trigger_auto_hide(app.clone(), gen, 3200);
}

pub fn is_point_inside_radial(app: &AppHandle, x: i32, y: i32) -> bool {
    let Some(state) = app.try_state::<AppState>() else {
        return false;
    };
    if !state.radial_visible.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(rect) = state.radial_rect.lock() else {
        return false;
    };
    let (left, top, right, bottom) = *rect;
    x >= left && x <= right && y >= top && y <= bottom
}

pub fn hide_radial_menu(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.radial_hover_paused.store(false, Ordering::SeqCst);
    if !state.radial_visible.swap(false, Ordering::SeqCst) {
        return;
    }
    sync_floating_hook_flag(&state);
    let _ = app.run_on_main_thread(|| {
        crate::native_radial::hide_on_main_thread();
    });
}

pub fn destroy_radial_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.radial_visible.store(false, Ordering::SeqCst);
        state.radial_hover_paused.store(false, Ordering::SeqCst);
        sync_floating_hook_flag(&state);
    }
    let _ = app.run_on_main_thread(|| {
        crate::native_radial::destroy_on_main_thread();
    });
}

fn schedule_radial_auto_hide(app: AppHandle, gen: u64, delay_ms: u64) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if let Some(st) = app.try_state::<AppState>() {
            if st.radial_generation.load(Ordering::SeqCst) == gen
                && !st.radial_hover_paused.load(Ordering::SeqCst)
            {
                hide_radial_menu(&app);
            }
        }
    });
}

pub fn set_radial_hover_paused_inner(app: &AppHandle, paused: bool) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.radial_hover_paused.store(paused, Ordering::SeqCst);
    if !paused && state.radial_visible.load(Ordering::SeqCst) {
        let gen = state.radial_generation.load(Ordering::SeqCst);
        schedule_radial_auto_hide(app.clone(), gen, 1100);
    }
}

pub fn show_radial_menu_at(app: &AppHandle, x: i32, y: i32, selection_at: Option<Instant>) {
    hide_trigger_badge(app);
    hide_toolbar(app);
    let state = app.state::<AppState>();
    if let Ok(mut guard) = state.radial_anchor.lock() {
        *guard = Some((x, y));
    }
    if let Ok(mut guard) = state.toolbar_anchor.lock() {
        *guard = None;
    }
    state.radial_hover_paused.store(false, Ordering::SeqCst);
    let gen = state.radial_generation.fetch_add(1, Ordering::SeqCst) + 1;
    state.radial_visible.store(true, Ordering::SeqCst);

    let app_ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(st) = app_ui.try_state::<AppState>() {
            if !st.radial_visible.load(Ordering::SeqCst)
                || st.radial_generation.load(Ordering::SeqCst) != gen
            {
                return;
            }
        }
        if let Some(actual_rect) = crate::native_radial::show_at_on_main_thread(&app_ui, x, y) {
            if let Some(started) = selection_at {
                crate::perf::record("selection_to_radial", started);
            }
            if let Some(st) = app_ui.try_state::<AppState>() {
                if let Ok(mut rect) = st.radial_rect.lock() {
                    *rect = actual_rect;
                }
                sync_floating_hook_flag(&st);
            }
        }
    });

    schedule_radial_auto_hide(app.clone(), gen, 4500);
}

pub fn expand_radial_from_badge(app: &AppHandle) {
    let anchor = app
        .try_state::<AppState>()
        .and_then(|s| s.badge_anchor.lock().ok().and_then(|g| *g));
    hide_trigger_badge(app);
    if let Some((x, y)) = anchor {
        show_radial_menu_at(app, x, y, None);
    }
}

pub fn is_point_inside_toolbar(app: &AppHandle, x: i32, y: i32) -> bool {
    let Some(state) = app.try_state::<AppState>() else {
        return false;
    };
    if !state.toolbar_visible.load(Ordering::Relaxed) {
        return false;
    }
    let Ok(rect) = state.toolbar_rect.lock() else {
        return false;
    };
    let (left, top, right, bottom) = *rect;
    x >= left && x <= right && y >= top && y <= bottom
}

pub fn hide_toolbar(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.toolbar_hover_paused.store(false, Ordering::SeqCst);
    if !state.toolbar_visible.swap(false, Ordering::SeqCst) {
        return;
    }
    sync_floating_hook_flag(&state);
    let _ = app.run_on_main_thread(|| {
        crate::native_toolbar::hide_on_main_thread();
    });
}

/// Destroys the native Win32 mini toolbar window when leaving Toolbar mode or exiting.
pub fn destroy_toolbar_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.toolbar_visible.store(false, Ordering::SeqCst);
        state.toolbar_hover_paused.store(false, Ordering::SeqCst);
        sync_floating_hook_flag(&state);
    }
    let _ = app.run_on_main_thread(|| {
        crate::native_toolbar::destroy_on_main_thread();
    });
}

fn schedule_toolbar_auto_hide(app: AppHandle, gen: u64, delay_ms: u64) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        if let Some(st) = app.try_state::<AppState>() {
            if st.toolbar_generation.load(Ordering::SeqCst) == gen
                && !st.toolbar_hover_paused.load(Ordering::SeqCst)
            {
                hide_toolbar(&app);
            }
        }
    });
}

pub fn set_toolbar_hover_paused_inner(app: &AppHandle, paused: bool) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.toolbar_hover_paused.store(paused, Ordering::SeqCst);
    if !paused && state.toolbar_visible.load(Ordering::SeqCst) {
        let gen = state.toolbar_generation.load(Ordering::SeqCst);
        schedule_toolbar_auto_hide(app.clone(), gen, 1100);
    }
}

/// Shows the native Win32 mini toolbar near `(x, y)` without stealing focus.
/// The window never takes keyboard focus (so Esc cannot reach it); it closes
/// on outside click (mouse hook), right-click, or auto-hide instead.
pub fn show_toolbar_at(app: &AppHandle, x: i32, y: i32, selection_at: Option<Instant>) {
    hide_trigger_badge(app);
    hide_radial_menu(app);
    let state = app.state::<AppState>();
    if let Ok(mut guard) = state.toolbar_anchor.lock() {
        *guard = Some((x, y));
    }
    if let Ok(mut guard) = state.radial_anchor.lock() {
        *guard = None;
    }
    state.toolbar_hover_paused.store(false, Ordering::SeqCst);
    let gen = state.toolbar_generation.fetch_add(1, Ordering::SeqCst) + 1;
    state.toolbar_visible.store(true, Ordering::SeqCst);

    let app_ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(st) = app_ui.try_state::<AppState>() {
            if !st.toolbar_visible.load(Ordering::SeqCst)
                || st.toolbar_generation.load(Ordering::SeqCst) != gen
            {
                return;
            }
        }
        if let Some(actual_rect) = crate::native_toolbar::show_at_on_main_thread(&app_ui, x, y) {
            if let Some(started) = selection_at {
                crate::perf::record("selection_to_toolbar", started);
            }
            if let Some(st) = app_ui.try_state::<AppState>() {
                if let Ok(mut rect) = st.toolbar_rect.lock() {
                    *rect = actual_rect;
                }
                sync_floating_hook_flag(&st);
            }
        }
    });

    // Auto-hide after 4.5s if ignored (paused while hovered), same as radial.
    schedule_toolbar_auto_hide(app.clone(), gen, 4500);
}
