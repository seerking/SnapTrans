use std::sync::atomic::Ordering;
use tauri::{AppHandle, State};

use super::floating::{destroy_radial_window, destroy_toolbar_window, destroy_trigger_window};
use super::window::apply_window_theme;
use super::AppState;
use crate::config::{self, AppConfig, SelectionMode};
use crate::{mouse_hook, security, shortcuts, tray};

#[tauri::command]
pub fn get_config(state: State<'_, AppState>) -> Result<AppConfig, String> {
    state
        .config
        .lock()
        .map(|cfg| config::sanitize_for_frontend(&cfg))
        .map_err(|e| format!("读取配置锁失败: {e}"))
}

#[tauri::command]
pub fn save_config(
    app: AppHandle,
    state: State<'_, AppState>,
    config: AppConfig,
) -> Result<(), String> {
    apply_config(&app, &state, config)
}

/// Persists `config` and applies every side effect (global shortcuts,
/// autostart, theme, mouse hook, clipboard watcher), rolling side
/// effects back if the disk write fails. Shared by the `save_config`
/// command and config-sync download, so a downloaded config behaves
/// exactly like one saved from Settings.
pub(crate) fn apply_config(
    app: &AppHandle,
    state: &AppState,
    mut config: AppConfig,
) -> Result<(), String> {
    let (prev_shortcuts, prev_autostart, prev_clip_watch) = {
        let guard = state
            .config
            .lock()
            .map_err(|e| format!("读取配置锁失败: {e}"))?;
        // Preserve stored plaintext secrets when frontend sends sanitized empty strings with has_*_key=true
        config::merge_secrets_from_stored(&mut config, &guard);
        (
            guard.shortcuts.clone(),
            guard.launch_at_startup,
            guard.clipboard_watch,
        )
    };

    let shortcuts_changed = prev_shortcuts.screenshot != config.shortcuts.screenshot
        || prev_shortcuts.selection != config.shortcuts.selection
        || prev_shortcuts.toggle_window != config.shortcuts.toggle_window;
    let was_suspended = state.shortcuts_suspended.swap(false, Ordering::SeqCst);

    if shortcuts_changed || was_suspended {
        if let Err(err) = shortcuts::reload_shortcuts(app, &config.shortcuts) {
            let _ = shortcuts::reload_shortcuts(app, &prev_shortcuts);
            return Err(err);
        }
    }

    if prev_autostart != config.launch_at_startup {
        if let Err(err) = security::set_launch_at_startup(config.launch_at_startup) {
            if shortcuts_changed || was_suspended {
                let _ = shortcuts::reload_shortcuts(app, &prev_shortcuts);
            }
            return Err(err);
        }
    }

    if let Err(err) = config::save_config(app, &config) {
        // Rollback side effects so disk, registry, and global shortcuts never diverge
        if prev_autostart != config.launch_at_startup {
            let _ = security::set_launch_at_startup(prev_autostart);
        }
        if shortcuts_changed || was_suspended {
            let _ = shortcuts::reload_shortcuts(app, &prev_shortcuts);
        }
        return Err(err);
    }

    let hook_enabled =
        config.mouse_selection_translate && config.selection_mode != SelectionMode::ShortcutOnly;
    let active_mode = if config.mouse_selection_translate {
        Some(config.selection_mode.clone())
    } else {
        None
    };
    let next_clip_watch = config.clipboard_watch;

    let next_theme = config.theme_mode.clone();

    {
        let mut guard = state
            .config
            .lock()
            .map_err(|e| format!("更新配置锁失败: {e}"))?;
        *guard = config;
    }

    apply_window_theme(app, &next_theme);
    mouse_hook::set_mouse_hook_enabled(app.clone(), hook_enabled);
    tray::sync_selection_menu_label(app, hook_enabled);
    // Destroy every floating window that is not the active mode so a stale
    // badge/radial/toolbar never lingers after a mode switch.
    if active_mode != Some(SelectionMode::Badge) {
        destroy_trigger_window(app);
    }
    if active_mode != Some(SelectionMode::Radial) {
        destroy_radial_window(app);
    }
    if active_mode != Some(SelectionMode::Toolbar) {
        destroy_toolbar_window(app);
    }
    if !prev_clip_watch && next_clip_watch {
        state.clipboard_watch_notify.notify_one();
    }

    Ok(())
}

#[tauri::command]
pub fn suspend_shortcuts(app: AppHandle, state: State<'_, AppState>) {
    state.shortcuts_suspended.store(true, Ordering::SeqCst);
    shortcuts::unregister_all_shortcuts(&app);
}

#[tauri::command]
pub fn resume_shortcuts(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    state.shortcuts_suspended.store(false, Ordering::SeqCst);
    let sc = state
        .config
        .lock()
        .map(|c| c.shortcuts.clone())
        .map_err(|e| format!("读取快捷键配置失败: {e}"))?;
    shortcuts::reload_shortcuts(&app, &sc)
}
