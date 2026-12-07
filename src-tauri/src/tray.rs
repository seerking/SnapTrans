use std::sync::Arc;
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager,
};

use crate::commands::{
    destroy_trigger_window, open_screenshot_overlay, prewarm_trigger_window, show_main_window,
    toggle_main_window, AppState,
};
use crate::config::{self, SelectionMode};
use crate::mouse_hook;

fn selection_menu_label(enabled: bool) -> &'static str {
    if enabled {
        "暂停鼠标划词"
    } else {
        "恢复鼠标划词"
    }
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let initial_sel = app
        .try_state::<AppState>()
        .and_then(|s| s.config.lock().ok().map(|c| c.mouse_selection_translate))
        .unwrap_or(true);

    let show_item = MenuItem::with_id(app, "show", "显示 / 隐藏悬浮窗", true, None::<&str>)?;
    let screenshot_item =
        MenuItem::with_id(app, "screenshot", "截图 OCR 翻译", true, None::<&str>)?;
    let toggle_sel_item = Arc::new(MenuItem::with_id(
        app,
        "toggle_selection",
        selection_menu_label(initial_sel),
        true,
        None::<&str>,
    )?);
    let settings_item = MenuItem::with_id(app, "settings", "打开设置", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 SnapTrans", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &show_item,
            &screenshot_item,
            toggle_sel_item.as_ref(),
            &settings_item,
            &sep,
            &quit_item,
        ],
    )?;

    let toggle_sel_for_cb = Arc::clone(&toggle_sel_item);
    let mut builder = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("SnapTrans · 秒译")
        .on_menu_event(move |app, event| match event.id.as_ref() {
            "show" => toggle_main_window(app),
            "screenshot" => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = open_screenshot_overlay(handle).await;
                });
            }
            "toggle_selection" => {
                if let Some(state) = app.try_state::<AppState>() {
                    let next_cfg = {
                        let Ok(mut guard) = state.config.lock() else {
                            return;
                        };
                        guard.mouse_selection_translate = !guard.mouse_selection_translate;
                        if guard.mouse_selection_translate
                            && guard.selection_mode == SelectionMode::ShortcutOnly
                        {
                            guard.selection_mode = SelectionMode::Badge;
                        }
                        guard.clone()
                    };
                    let _ = config::save_config(app, &next_cfg);
                    let hook_on = next_cfg.mouse_selection_translate
                        && next_cfg.selection_mode != SelectionMode::ShortcutOnly;
                    mouse_hook::set_mouse_hook_enabled(app.clone(), hook_on);
                    if hook_on && next_cfg.selection_mode == SelectionMode::Badge {
                        prewarm_trigger_window(app.clone());
                    } else {
                        destroy_trigger_window(app);
                    }
                    let _ = toggle_sel_for_cb.set_text(selection_menu_label(
                        next_cfg.mouse_selection_translate,
                    ));
                    let _ = app.emit_to("main", "config:updated", next_cfg);
                }
            }
            "settings" => {
                show_main_window(app);
                let _ = app.emit_to("main", "snaptrans:open-settings", ());
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}
