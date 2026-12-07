use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle,
};

use crate::commands::{open_screenshot_overlay_async, toggle_main_window};

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "show", "显示 / 隐藏悬浮窗", true, None::<&str>)?;
    let screenshot_item =
        MenuItem::with_id(app, "screenshot", "截图 OCR 翻译", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 SnapTrans", true, None::<&str>)?;

    let menu = Menu::with_items(app, &[&show_item, &screenshot_item, &quit_item])?;

    let mut builder = TrayIconBuilder::new()
        .menu(&menu)
        .tooltip("SnapTrans · 秒译")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => toggle_main_window(app),
            "screenshot" => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = open_screenshot_overlay_async(handle).await;
                });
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
