use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_clipboard_manager::ClipboardExt;

use crate::capture::{self, CapturedScreen, OcrRegion};
use crate::config::{self, AppConfig};
use crate::ocr;
use crate::providers;
use crate::shortcuts;
use crate::updater::{self, UpdateInfo};

pub struct AppState {
    pub config: Mutex<AppConfig>,
    pub pinned: Mutex<bool>,
    pub captured_screen: Mutex<Option<CapturedScreen>>,
    pub suppress_clipboard_watch: AtomicBool,
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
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

pub fn close_overlay_window(app: &AppHandle) {
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.close();
    }
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut guard) = state.captured_screen.lock() {
            *guard = None;
        }
    }
}

/// Captures the full virtual screen in a blocking worker thread first, then opens a
/// non-fullscreen borderless overlay sized precisely to physical virtual screen bounds.
pub async fn open_screenshot_overlay_async(app: AppHandle) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window("overlay") {
        let _ = existing.set_focus();
        return Ok(());
    }

    // Hide main window briefly if visible so it doesn't obstruct the capture
    let main_was_visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    if main_was_visible {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.hide();
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    let captured = tokio::task::spawn_blocking(capture::capture_virtual_screen)
        .await
        .map_err(|e| format!("截屏任务异常: {e}"))??;

    let bounds = captured.bounds;
    {
        let state = app.state::<AppState>();
        let mut guard = state
            .captured_screen
            .lock()
            .map_err(|e| format!("保存截屏缓存失败: {e}"))?;
        *guard = Some(captured);
    }

    let overlay = WebviewWindowBuilder::new(&app, "overlay", WebviewUrl::App("index.html#overlay".into()))
        .title("SnapTrans Screenshot")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .resizable(false)
        .skip_taskbar(true)
        .visible(false)
        .build()
        .map_err(|e| format!("无法打开截图遮罩窗: {e}"))?;

    let _ = overlay.set_position(PhysicalPosition::new(bounds.x, bounds.y));
    let _ = overlay.set_size(PhysicalSize::new(bounds.width, bounds.height));
    let _ = overlay.show();
    let _ = overlay.set_focus();

    // Fail-safe: if user Alt+Tabs away from overlay, close it so desktop can never get stuck
    let app_for_blur = app.clone();
    overlay.on_window_event(move |event| {
        if let WindowEvent::Focused(false) = event {
            close_overlay_window(&app_for_blur);
        }
    });

    Ok(())
}

#[tauri::command]
pub fn get_config(state: State<'_, AppState>) -> Result<AppConfig, String> {
    state
        .config
        .lock()
        .map(|cfg| cfg.clone())
        .map_err(|e| format!("读取配置锁失败: {e}"))
}

#[tauri::command]
pub fn save_config(
    app: AppHandle,
    state: State<'_, AppState>,
    config: AppConfig,
) -> Result<(), String> {
    let shortcuts_changed = {
        let guard = state
            .config
            .lock()
            .map_err(|e| format!("读取配置锁失败: {e}"))?;
        guard.shortcuts.screenshot != config.shortcuts.screenshot
            || guard.shortcuts.selection != config.shortcuts.selection
            || guard.shortcuts.toggle_window != config.shortcuts.toggle_window
    };

    if shortcuts_changed {
        shortcuts::reload_shortcuts(&app, &config.shortcuts)?;
    }

    config::save_config(&app, &config)?;
    let mut guard = state
        .config
        .lock()
        .map_err(|e| format!("更新配置锁失败: {e}"))?;
    *guard = config;
    Ok(())
}

#[tauri::command]
pub fn suspend_shortcuts(app: AppHandle) {
    shortcuts::unregister_all_shortcuts(&app);
}

#[tauri::command]
pub fn resume_shortcuts(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let sc = state
        .config
        .lock()
        .map(|c| c.shortcuts.clone())
        .map_err(|e| format!("读取快捷键配置失败: {e}"))?;
    shortcuts::reload_shortcuts(&app, &sc)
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
pub fn hide_main_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

#[tauri::command]
pub fn close_screenshot_overlay(app: AppHandle) {
    close_overlay_window(&app);
}

#[tauri::command]
pub async fn open_screenshot_overlay(app: AppHandle) -> Result<(), String> {
    open_screenshot_overlay_async(app).await
}

#[tauri::command]
pub async fn capture_and_ocr(app: AppHandle, region: OcrRegion) -> Result<String, String> {
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.close();
    }

    let captured = {
        let state = app.state::<AppState>();
        let mut guard = state
            .captured_screen
            .lock()
            .map_err(|e| format!("读取截屏缓存失败: {e}"))?;
        guard.take()
    }
    .ok_or_else(|| "截屏缓存已失效，请重新截图".to_string())?;

    // Run crop + WinRT OCR off the Tokio async / UI thread to prevent STA/MTA deadlock
    let text = tokio::task::spawn_blocking(move || {
        let (cropped, cw, ch) = captured.crop_bgra8(&region)?;
        ocr::recognize_bgra8(&cropped, cw, ch)
    })
    .await
    .map_err(|e| format!("OCR 线程异常: {e}"))??;

    show_main_window(&app);
    if !text.trim().is_empty() {
        let _ = app.emit("snaptrans:incoming-text", text.clone());
    }

    Ok(text)
}

#[tauri::command]
pub async fn capture_selection_text(app: AppHandle) -> Result<String, String> {
    let state = app.state::<AppState>();
    state.suppress_clipboard_watch.store(true, Ordering::SeqCst);

    let result = async {
        // Wait for user to release Alt/Ctrl/Shift so SendInput(Ctrl+C) never sends Alt+Ctrl+C
        let _ = tokio::task::spawn_blocking(|| capture::wait_for_modifiers_release(800)).await;

        let previous_text = app.clipboard().read_text().ok();
        let seq_before = capture::get_clipboard_sequence_number();

        let _ = tokio::task::spawn_blocking(capture::simulate_copy_shortcut).await;

        // Poll clipboard sequence number instead of blind fixed sleep
        let mut changed = false;
        for _ in 0..25 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if capture::get_clipboard_sequence_number() != seq_before {
                changed = true;
                break;
            }
        }

        if !changed {
            return Err("未检测到选中文本，请先划选文字再按快捷键".to_string());
        }

        let selected = app
            .clipboard()
            .read_text()
            .map_err(|e| format!("读取剪贴板失败: {e}"))?;

        if let Some(prev) = previous_text {
            let _ = app.clipboard().write_text(prev);
        }

        show_main_window(&app);
        if !selected.trim().is_empty() {
            let _ = app.emit("snaptrans:incoming-text", selected.clone());
        }

        Ok(selected)
    }
    .await;

    // Brief cooldown before re-enabling clipboard watch so our restore write isn't picked up
    tokio::time::sleep(Duration::from_millis(120)).await;
    state.suppress_clipboard_watch.store(false, Ordering::SeqCst);

    result
}

#[tauri::command]
pub async fn translate_text_stream(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    text: String,
    source_lang: String,
    target_lang: String,
    provider_id: String,
) -> Result<(), String> {
    let provider = {
        let guard = state
            .config
            .lock()
            .map_err(|e| format!("读取配置锁失败: {e}"))?;
        guard
            .providers
            .iter()
            .find(|p| p.id == provider_id)
            .cloned()
            .ok_or_else(|| format!("未找到翻译引擎: {provider_id}"))?
    };

    tauri::async_runtime::spawn(async move {
        providers::translate_stream(app, provider, request_id, text, source_lang, target_lang)
            .await;
    });

    Ok(())
}

#[tauri::command]
pub async fn check_update() -> Result<UpdateInfo, String> {
    updater::check_for_update().await
}

#[tauri::command]
pub async fn download_and_install_update(
    app: AppHandle,
    download_url: String,
    asset_name: String,
) -> Result<(), String> {
    updater::download_and_install(app, download_url, asset_name).await
}
