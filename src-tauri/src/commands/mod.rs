use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{
    ipc::Response, AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, State, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};
use tauri_plugin_clipboard_manager::ClipboardExt;

use crate::capture::{self, CapturedScreen, OcrRegion};
use crate::config::{self, AppConfig};
use crate::local_llm::{LocalLlmManager, LocalLlmStatus};
use crate::ocr;
use crate::providers;
use crate::shortcuts;
use crate::updater::{self, UpdateInfo};

pub struct AppState {
    pub config: Mutex<AppConfig>,
    pub pinned: Mutex<bool>,
    pub captured_screen: Mutex<Option<CapturedScreen>>,
    pub captured_bmp: Mutex<Option<Vec<u8>>>,
    pub suppress_clipboard_watch: AtomicBool,
    pub last_shown_ms: AtomicU64,
    pub local_llm: LocalLlmManager,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayActivatePayload {
    pub physical_width: u32,
    pub physical_height: u32,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.last_shown_ms.store(now_ms(), Ordering::SeqCst);
    }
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

fn ensure_overlay_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window("overlay") {
        return Ok(existing);
    }

    WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
        .title("SnapTrans Screenshot")
        .decorations(false)
        .transparent(false)
        .always_on_top(true)
        .resizable(false)
        .skip_taskbar(true)
        .visible(false)
        .build()
        .map_err(|e| format!("无法初始化截图遮罩窗: {e}"))
}

/// Pre-warms the hidden overlay WebView2 window shortly after startup so screenshots open instantaneously.
pub fn prewarm_overlay_window(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        let _ = ensure_overlay_window(&app);
    });
}

/// Hides the pre-warmed overlay window and releases cached screenshot memory immediately.
pub fn close_overlay_window(app: &AppHandle) {
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.hide();
        let _ = overlay.emit("overlay:clear", ());
    }
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut guard) = state.captured_screen.lock() {
            *guard = None;
        };
        if let Ok(mut guard) = state.captured_bmp.lock() {
            *guard = None;
        };
    }
}

/// Captures the full virtual desktop as raw binary BMP, then shows the pre-warmed overlay window.
pub async fn open_screenshot_overlay_async(app: AppHandle) -> Result<(), String> {
    let overlay = ensure_overlay_window(&app)?;
    if overlay.is_visible().unwrap_or(false) {
        let _ = overlay.set_focus();
        return Ok(());
    }

    let main_was_visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    if main_was_visible {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.hide();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let (captured, bmp_bytes) = tokio::task::spawn_blocking(|| {
        let screen = capture::capture_virtual_screen()?;
        let bmp = screen.to_bmp_bytes();
        Ok::<_, String>((screen, bmp))
    })
    .await
    .map_err(|e| format!("截屏任务异常: {e}"))??;

    let bounds = captured.bounds;
    {
        let state = app.state::<AppState>();
        if let Ok(mut guard) = state.captured_screen.lock() {
            *guard = Some(captured);
        };
        if let Ok(mut guard) = state.captured_bmp.lock() {
            *guard = Some(bmp_bytes);
        };
    }

    let _ = overlay.set_position(PhysicalPosition::new(bounds.x, bounds.y));
    let _ = overlay.set_size(PhysicalSize::new(bounds.width, bounds.height));
    let _ = overlay.emit(
        "overlay:activate",
        OverlayActivatePayload {
            physical_width: bounds.width,
            physical_height: bounds.height,
        },
    );
    let _ = overlay.show();
    let _ = overlay.set_focus();

    Ok(())
}

/// Zero-base64, zero-JSON binary IPC endpoint returning raw BMP bytes to the overlay window.
#[tauri::command]
pub fn get_screenshot_bmp(state: State<'_, AppState>) -> Result<Response, String> {
    let bytes = state
        .captured_bmp
        .lock()
        .map_err(|e| format!("读取截屏图像失败: {e}"))?
        .take()
        .ok_or_else(|| "截屏图像缓存为空".to_string())?;
    Ok(Response::new(bytes))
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
    if let Err(err) = open_screenshot_overlay_async(app.clone()).await {
        show_main_window(&app);
        let _ = app.emit("snaptrans:error", err.clone());
        return Err(err);
    }
    Ok(())
}

#[tauri::command]
pub async fn capture_and_ocr(app: AppHandle, region: OcrRegion) -> Result<String, String> {
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.hide();
        let _ = overlay.emit("overlay:clear", ());
    }

    let captured = {
        let state = app.state::<AppState>();
        if let Ok(mut bmp_guard) = state.captured_bmp.lock() {
            *bmp_guard = None;
        };
        let mut guard = state
            .captured_screen
            .lock()
            .map_err(|e| format!("读取截屏缓存失败: {e}"))?;
        guard.take()
    };

    let Some(captured) = captured else {
        let err = "截屏缓存已失效，请重新截图".to_string();
        show_main_window(&app);
        let _ = app.emit("snaptrans:error", err.clone());
        return Err(err);
    };

    let ocr_res = tokio::task::spawn_blocking(move || {
        let (cropped, cw, ch) = captured.crop_bgra8(&region)?;
        ocr::recognize_bgra8(&cropped, cw, ch)
    })
    .await
    .map_err(|e| format!("OCR 线程异常: {e}"))
    .and_then(|r| r);

    show_main_window(&app);

    match ocr_res {
        Ok(text) => {
            if text.trim().is_empty() {
                let _ = app.emit("snaptrans:error", "未在选区识别到文字".to_string());
            } else {
                let _ = app.emit("snaptrans:incoming-text", text.clone());
            }
            Ok(text)
        }
        Err(err) => {
            let _ = app.emit("snaptrans:error", err.clone());
            Err(err)
        }
    }
}

pub async fn capture_selection_text_inner(
    app: AppHandle,
    from_mouse_hook: bool,
) -> Result<String, String> {
    let state = app.state::<AppState>();
    if state
        .suppress_clipboard_watch
        .swap(true, Ordering::SeqCst)
    {
        return Ok(String::new());
    }

    let result = async {
        if from_mouse_hook {
            tokio::time::sleep(Duration::from_millis(35)).await;
        } else {
            let _ = tokio::task::spawn_blocking(|| capture::wait_for_modifiers_release(200)).await;
        }

        let previous_text = app.clipboard().read_text().ok();
        let seq_before = capture::get_clipboard_sequence_number();

        let _ = tokio::task::spawn_blocking(capture::simulate_copy_shortcut).await;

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

        let selected = app
            .clipboard()
            .read_text()
            .map_err(|e| format!("读取剪贴板失败: {e}"))?;

        if let Some(prev) = previous_text {
            let _ = app.clipboard().write_text(prev);
        }

        if !selected.trim().is_empty() {
            let app_show = app.clone();
            let _ = app.run_on_main_thread(move || {
                show_main_window(&app_show);
            });
            let _ = app.emit("snaptrans:incoming-text", selected.clone());
        }

        Ok(selected)
    }
    .await;

    tokio::time::sleep(Duration::from_millis(80)).await;
    state.suppress_clipboard_watch.store(false, Ordering::SeqCst);

    result
}

#[tauri::command]
pub async fn capture_selection_text(app: AppHandle) -> Result<String, String> {
    capture_selection_text_inner(app, false).await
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

#[tauri::command]
pub fn get_local_llm_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<LocalLlmStatus, String> {
    state.local_llm.status(&app)
}

#[tauri::command]
pub async fn install_local_hunyuan(
    app: AppHandle,
    state: State<'_, AppState>,
    mirror: String,
) -> Result<LocalLlmStatus, String> {
    state.local_llm.install_hunyuan(&app, &mirror).await
}

#[tauri::command]
pub async fn start_local_hunyuan(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<LocalLlmStatus, String> {
    let _ = state.local_llm.ensure_running(&app).await?;
    state.local_llm.status(&app)
}

#[tauri::command]
pub fn stop_local_hunyuan(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<LocalLlmStatus, String> {
    state.local_llm.stop();
    state.local_llm.status(&app)
}

#[tauri::command]
pub fn delete_local_hunyuan_model(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<LocalLlmStatus, String> {
    state.local_llm.delete_model(&app)
}
