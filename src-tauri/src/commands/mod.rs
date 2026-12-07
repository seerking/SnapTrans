use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_clipboard_manager::ClipboardExt;

use crate::capture::{self, OcrRegion};
use crate::config::{self, AppConfig};
use crate::ocr;
use crate::providers;

pub struct AppState {
    pub config: Mutex<AppConfig>,
    pub pinned: Mutex<bool>,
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

pub fn open_screenshot_overlay_inner(app: &AppHandle) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window("overlay") {
        let _ = existing.set_focus();
        return Ok(());
    }

    WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("index.html#overlay".into()))
        .title("SnapTrans Screenshot")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .fullscreen(true)
        .skip_taskbar(true)
        .build()
        .map_err(|e| format!("无法打开截图遮罩窗: {e}"))?;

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
    config::save_config(&app, &config)?;
    let mut guard = state
        .config
        .lock()
        .map_err(|e| format!("更新配置锁失败: {e}"))?;
    *guard = config;
    Ok(())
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
pub fn open_screenshot_overlay(app: AppHandle) -> Result<(), String> {
    open_screenshot_overlay_inner(&app)
}

#[tauri::command]
pub async fn capture_and_ocr(app: AppHandle, region: OcrRegion) -> Result<String, String> {
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.close();
    }

    // Brief delay so the overlay window fully disappears before GDI capture
    tokio::time::sleep(Duration::from_millis(80)).await;

    let pixels = capture::capture_region_bgra8(&region)?;
    let text = ocr::recognize_bgra8(&pixels, region.width, region.height)?;

    show_main_window(&app);
    if !text.trim().is_empty() {
        let _ = app.emit("snaptrans:incoming-text", text.clone());
    }

    Ok(text)
}

#[tauri::command]
pub async fn capture_selection_text(app: AppHandle) -> Result<String, String> {
    // Save user's original clipboard text to restore afterwards
    let previous = app.clipboard().read_text().ok();

    capture::simulate_copy_shortcut();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let selected = app
        .clipboard()
        .read_text()
        .map_err(|e| format!("读取剪贴板失败: {e}"))?;

    if let Some(prev) = previous {
        let _ = app.clipboard().write_text(prev);
    }

    show_main_window(&app);
    if !selected.trim().is_empty() {
        let _ = app.emit("snaptrans:incoming-text", selected.clone());
    }

    Ok(selected)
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
