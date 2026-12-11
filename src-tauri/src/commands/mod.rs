use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{
    ipc::Response, menu::MenuItem, AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize,
    State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry,
};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::capture::{self, CapturedScreen, OcrRegion};
use crate::config::{self, AppConfig, OcrEngineKind, ProviderConfig, SelectionMode};
use crate::local_llm::{LocalLlmManager, LocalLlmStatus};
use crate::mouse_hook;
use crate::ocr::{
    self,
    rapid::{RapidOcrManager, RapidOcrStatus},
};
use crate::providers;
use crate::security;
use crate::shortcuts;
use crate::tray;
use crate::updater::{self, UpdateInfo};

pub struct AppState {
    pub config: Mutex<AppConfig>,
    pub pinned: Mutex<bool>,
    pub captured_screen: Mutex<Option<CapturedScreen>>,
    pub clipboard_suppress_count: AtomicUsize,
    pub capture_selection_in_flight: AtomicBool,
    pub last_clipboard_seq: AtomicU32,
    pub last_shown_ms: AtomicU64,
    pub auto_hide_suspended: AtomicBool,
    pub active_translation: Mutex<Option<(String, AbortHandle)>>,
    pub badge_anchor: Mutex<Option<(i32, i32)>>,
    pub badge_generation: AtomicU64,
    pub trigger_visible: AtomicBool,
    pub trigger_hover_paused: AtomicBool,
    pub trigger_rect: Mutex<(i32, i32, i32, i32)>,
    pub overlay_visible: AtomicBool,
    pub overlay_opening: AtomicBool,
    pub overlay_session_id: AtomicU64,
    pub shortcuts_suspended: AtomicBool,
    pub updating: AtomicBool,
    pub tray_toggle_sel_item: Mutex<Option<Arc<MenuItem<Wry>>>>,
    pub clipboard_watch_notify: Arc<Notify>,
    pub local_llm: LocalLlmManager,
    pub rapid_ocr: RapidOcrManager,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayActivatePayload {
    pub physical_width: u32,
    pub physical_height: u32,
}

struct BoolResetGuard<'a>(&'a AtomicBool);
impl Drop for BoolResetGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct ClipboardSuppressGuard<'a>(&'a AtomicUsize);
impl<'a> ClipboardSuppressGuard<'a> {
    fn enter(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}
impl Drop for ClipboardSuppressGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Monotonic millisecond clock immune to NTP or manual system clock jumps.
pub fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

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

fn ensure_overlay_window(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(existing) = app.get_webview_window("overlay") {
        return Ok(existing);
    }

    let win = WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
        .title("SnapTrans Screenshot")
        .inner_size(1.0, 1.0)
        .decorations(false)
        .transparent(false)
        .always_on_top(true)
        .resizable(false)
        .skip_taskbar(true)
        .visible(false)
        .build()
        .map_err(|e| format!("无法初始化截图遮罩窗: {e}"))?;

    // Guard against Alt+F4 or external destruction so overlay_visible & BMP cache never stick
    let app_handle = app.clone();
    win.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            close_overlay_window(&app_handle);
        }
        WindowEvent::Destroyed => {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.overlay_session_id.fetch_add(1, Ordering::SeqCst);
                state.overlay_visible.store(false, Ordering::SeqCst);
                if let Ok(mut guard) = state.captured_screen.lock() {
                    *guard = None;
                }
            }
        }
        _ => {}
    });

    Ok(win)
}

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

pub fn hide_trigger_badge(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    state.trigger_hover_paused.store(false, Ordering::SeqCst);
    if !state.trigger_visible.swap(false, Ordering::SeqCst) {
        return;
    }
    mouse_hook::set_trigger_visible_flag(false);
    let _ = app.run_on_main_thread(|| {
        crate::native_trigger::hide_on_main_thread();
    });
}

/// Destroys the native Win32 trigger badge window when leaving Badge mode or exiting.
pub fn destroy_trigger_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.trigger_visible.store(false, Ordering::SeqCst);
        state.trigger_hover_paused.store(false, Ordering::SeqCst);
    }
    mouse_hook::set_trigger_visible_flag(false);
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
pub fn show_trigger_badge_at(app: &AppHandle, x: i32, y: i32) {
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
            if let Some(st) = app_ui.try_state::<AppState>() {
                if let Ok(mut rect) = st.trigger_rect.lock() {
                    *rect = actual_rect;
                }
            }
            // Enable fast-path hook checks only AFTER trigger_rect is updated
            mouse_hook::set_trigger_visible_flag(true);
        }
    });

    // Auto-hide badge after 3.2s if user ignores it (paused while hovered)
    schedule_trigger_auto_hide(app.clone(), gen, 3200);
}

pub fn close_overlay_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.overlay_session_id.fetch_add(1, Ordering::SeqCst);
        state.overlay_visible.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = state.captured_screen.lock() {
            *guard = None;
        };
    }
    let app_ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(overlay) = app_ui.get_webview_window("overlay") {
            let _ = overlay.hide();
            // Destroy overlay WebView2 immediately on close to reclaim ~25-40 MB idle RAM
            let _ = overlay.destroy();
        }
    });
}

pub async fn open_screenshot_overlay_async(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.overlay_visible.load(Ordering::SeqCst) {
        let app_focus = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(overlay) = app_focus.get_webview_window("overlay") {
                let _ = overlay.set_focus();
            }
        });
        return Ok(());
    }

    if state
        .overlay_opening
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(());
    }
    let _opening_guard = BoolResetGuard(&state.overlay_opening);

    // Hide native trigger badge & main window synchronously on main thread before capturing
    state.trigger_hover_paused.store(false, Ordering::SeqCst);
    let badge_was_visible = state.trigger_visible.swap(false, Ordering::SeqCst);
    mouse_hook::set_trigger_visible_flag(false);

    let (hide_tx, hide_rx) = tokio::sync::oneshot::channel::<bool>();
    let app_hide = app.clone();
    let _ = app.run_on_main_thread(move || {
        crate::native_trigger::hide_on_main_thread();
        let mut hid_any = badge_was_visible;
        if let Some(w) = app_hide.get_webview_window("main") {
            if w.is_visible().unwrap_or(false) {
                let _ = w.hide();
                hid_any = true;
            }
        }
        let _ = hide_tx.send(hid_any);
    });
    if hide_rx.await.unwrap_or(false) {
        // Brief pause for DWM composition frame after hiding our own windows
        tokio::time::sleep(Duration::from_millis(35)).await;
    }

    let captured = tokio::task::spawn_blocking(capture::capture_virtual_screen)
        .await
        .map_err(|e| format!("截屏任务异常: {e}"))??;

    let bounds = captured.bounds;
    let session_id = state.overlay_session_id.fetch_add(1, Ordering::SeqCst) + 1;
    {
        if let Ok(mut guard) = state.captured_screen.lock() {
            *guard = Some(captured);
        };
    }

    let app_ui = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    let _ = app.run_on_main_thread(move || {
        let res = (|| -> Result<(), String> {
            let overlay = ensure_overlay_window(&app_ui)?;
            #[cfg(target_os = "windows")]
            {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::UI::WindowsAndMessaging::{
                    SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE,
                };
                if let Ok(raw_hwnd) = overlay.hwnd() {
                    unsafe {
                        let _ = SetWindowPos(
                            HWND(raw_hwnd.0),
                            HWND_TOPMOST,
                            bounds.x,
                            bounds.y,
                            bounds.width as i32,
                            bounds.height as i32,
                            SWP_NOACTIVATE,
                        );
                    }
                } else {
                    let _ = overlay.set_position(PhysicalPosition::new(bounds.x, bounds.y));
                    let _ = overlay.set_size(PhysicalSize::new(bounds.width, bounds.height));
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = overlay.set_position(PhysicalPosition::new(bounds.x, bounds.y));
                let _ = overlay.set_size(PhysicalSize::new(bounds.width, bounds.height));
            }

            let _ = overlay.emit(
                "overlay:activate",
                OverlayActivatePayload {
                    physical_width: bounds.width,
                    physical_height: bounds.height,
                },
            );
            let _ = session_id;
            Ok(())
        })();
        let _ = tx.send(res);
    });

    rx.await.map_err(|_| "打开截图遮罩超时".to_string())??;
    Ok(())
}

/// Allows `ScreenshotOverlay` to pull active screenshot dimensions on cold mount
/// in case `overlay:activate` was emitted before its JS event listener registered.
#[tauri::command]
pub fn get_overlay_meta(state: State<'_, AppState>) -> Option<OverlayActivatePayload> {
    state
        .captured_screen
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref().map(|s| OverlayActivatePayload {
                physical_width: s.bounds.width,
                physical_height: s.bounds.height,
            })
        })
}

/// Called by `ScreenshotOverlay` once the frozen BMP `<img>` has finished painting (`onLoad`),
/// eliminating the black flash on open.
#[tauri::command]
pub fn show_screenshot_overlay(app: AppHandle, state: State<'_, AppState>) {
    let session = state.overlay_session_id.load(Ordering::SeqCst);
    let has_capture = state
        .captured_screen
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(false);
    if !has_capture {
        return;
    }
    let app_ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        // Re-verify session and capture on main thread to avoid showing after close_overlay_window
        let Some(st) = app_ui.try_state::<AppState>() else {
            return;
        };
        if st.overlay_session_id.load(Ordering::SeqCst) != session {
            return;
        }
        let still_has = st
            .captured_screen
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
        if !still_has {
            return;
        }
        st.overlay_visible.store(true, Ordering::SeqCst);
        if let Some(overlay) = app_ui.get_webview_window("overlay") {
            let _ = overlay.show();
            let _ = overlay.set_focus();
        }
    });
}

/// Zero-base64, zero-JSON binary IPC endpoint returning raw BMP bytes without holding the mutex during copy.
#[tauri::command]
pub async fn get_screenshot_bmp(state: State<'_, AppState>) -> Result<Response, String> {
    let bmp_arc = state
        .captured_screen
        .lock()
        .map_err(|e| format!("读取截屏图像失败: {e}"))?
        .as_ref()
        .map(|s| Arc::clone(&s.bmp))
        .ok_or_else(|| "截屏图像缓存为空".to_string())?;

    let bytes = tokio::task::spawn_blocking(move || bmp_arc.as_ref().clone())
        .await
        .map_err(|e| format!("复制截屏数据失败: {e}"))?;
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
    let (prev_shortcuts, prev_autostart, prev_clip_watch) = {
        let guard = state
            .config
            .lock()
            .map_err(|e| format!("读取配置锁失败: {e}"))?;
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
        if let Err(err) = shortcuts::reload_shortcuts(&app, &config.shortcuts) {
            let _ = shortcuts::reload_shortcuts(&app, &prev_shortcuts);
            return Err(err);
        }
    }

    if prev_autostart != config.launch_at_startup {
        if let Err(err) = security::set_launch_at_startup(config.launch_at_startup) {
            if shortcuts_changed || was_suspended {
                let _ = shortcuts::reload_shortcuts(&app, &prev_shortcuts);
            }
            return Err(err);
        }
    }

    if let Err(err) = config::save_config(&app, &config) {
        // Rollback side effects so disk, registry, and global shortcuts never diverge
        if prev_autostart != config.launch_at_startup {
            let _ = security::set_launch_at_startup(prev_autostart);
        }
        if shortcuts_changed || was_suspended {
            let _ = shortcuts::reload_shortcuts(&app, &prev_shortcuts);
        }
        return Err(err);
    }

    let hook_enabled =
        config.mouse_selection_translate && config.selection_mode != SelectionMode::ShortcutOnly;
    let badge_enabled =
        config.mouse_selection_translate && config.selection_mode == SelectionMode::Badge;
    let next_clip_watch = config.clipboard_watch;

    {
        let mut guard = state
            .config
            .lock()
            .map_err(|e| format!("更新配置锁失败: {e}"))?;
        *guard = config;
    }

    mouse_hook::set_mouse_hook_enabled(app.clone(), hook_enabled);
    tray::sync_selection_menu_label(&app, hook_enabled);
    if !badge_enabled {
        destroy_trigger_window(&app);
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
    let previous_text = app.clipboard().read_text().ok();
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

    // Restore original clipboard text after target app processes Ctrl+V
    if let Some(prev) = previous_text {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = app.clipboard().write_text(prev);
        state
            .last_clipboard_seq
            .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);
    }

    Ok(())
}

#[tauri::command]
pub fn close_screenshot_overlay(app: AppHandle) {
    close_overlay_window(&app);
}

#[tauri::command]
pub async fn open_screenshot_overlay(app: AppHandle) -> Result<(), String> {
    if let Err(err) = open_screenshot_overlay_async(app.clone()).await {
        let app_show = app.clone();
        let _ = app.run_on_main_thread(move || {
            show_main_window(&app_show);
        });
        let _ = app.emit("snaptrans:error", err.clone());
        return Err(err);
    }
    Ok(())
}

#[tauri::command]
pub async fn capture_and_ocr(
    app: AppHandle,
    region: OcrRegion,
    copy_only: Option<bool>,
) -> Result<String, String> {
    let captured = {
        let state = app.state::<AppState>();
        state.overlay_session_id.fetch_add(1, Ordering::SeqCst);
        state.overlay_visible.store(false, Ordering::SeqCst);
        let mut guard = state
            .captured_screen
            .lock()
            .map_err(|e| format!("读取截屏缓存失败: {e}"))?;
        guard.take()
    };

    let app_hide = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(overlay) = app_hide.get_webview_window("overlay") {
            let _ = overlay.hide();
            // Destroy overlay WebView2 immediately after capture to reclaim ~25-40 MB idle RAM
            let _ = overlay.destroy();
        }
    });

    let Some(captured) = captured else {
        let err = "截屏缓存已失效，请重新截图".to_string();
        let app_show = app.clone();
        let _ = app.run_on_main_thread(move || {
            show_main_window(&app_show);
        });
        let _ = app.emit("snaptrans:error", err.clone());
        return Err(err);
    };

    // Anchor main window just below the captured selection box
    let anchor = (
        captured.bounds.x + region.x,
        captured.bounds.y + region.y + region.height as i32,
    );

    let preferred_engine = app
        .state::<AppState>()
        .config
        .lock()
        .map(|c| c.ocr_engine.clone())
        .unwrap_or_default();
    let app_for_ocr = app.clone();

    let ocr_res = tokio::task::spawn_blocking(move || {
        let (cropped, cw, ch) = captured.crop_bgra8(&region)?;
        let st = app_for_ocr.state::<AppState>();

        if preferred_engine == OcrEngineKind::RapidOcr
            && !st.updating.load(Ordering::SeqCst)
            && st.rapid_ocr.is_installed(&app_for_ocr)
        {
            match st
                .rapid_ocr
                .recognize_bgra8_blocking(&app_for_ocr, &cropped, cw, ch)
            {
                Ok(text) => return Ok(text),
                Err(_) => {
                    // Seamless fallback to built-in Windows OCR if RapidOCR fails
                    return ocr::recognize_windows_bgra8(&cropped, cw, ch);
                }
            }
        }

        ocr::recognize_windows_bgra8(&cropped, cw, ch)
    })
    .await
    .map_err(|e| format!("OCR 线程异常: {e}"))
    .and_then(|r| r);

    if copy_only.unwrap_or(false) {
        if let Ok(ref text) = ocr_res {
            if !text.trim().is_empty() {
                let state = app.state::<AppState>();
                let _guard = ClipboardSuppressGuard::enter(&state.clipboard_suppress_count);
                let _ = app.clipboard().write_text(text.clone());
                state
                    .last_clipboard_seq
                    .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);
                let _ = app.emit("snaptrans:ocr-copied", text.chars().count());
                return Ok(text.clone());
            }
        }
    }

    let app_show = app.clone();
    let _ = app.run_on_main_thread(move || {
        show_main_window_at(&app_show, Some(anchor));
    });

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

    let previous_text = app.clipboard().read_text().ok();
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

    if let Some(prev) = previous_text {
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

#[tauri::command]
pub fn cancel_translation(state: State<'_, AppState>, request_id: Option<String>) {
    if let Ok(mut guard) = state.active_translation.lock() {
        let should_abort = match (&*guard, &request_id) {
            (Some((active_id, _)), Some(req_id)) => active_id == req_id,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if should_abort {
            if let Some((_, handle)) = guard.take() {
                handle.abort();
            }
        }
    }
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

    // Abort previous and register new task under a single lock acquisition so concurrent calls never leak orphans
    let mut guard = state
        .active_translation
        .lock()
        .map_err(|e| format!("翻译任务锁异常: {e}"))?;
    if let Some((_, old_handle)) = guard.take() {
        old_handle.abort();
    }

    let req_id_clone = request_id.clone();
    let join_handle = tokio::spawn(async move {
        providers::translate_stream(app, provider, req_id_clone, text, source_lang, target_lang)
            .await;
    });
    *guard = Some((request_id, join_handle.abort_handle()));

    Ok(())
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<UpdateInfo, String> {
    updater::check_for_update(&app).await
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
pub async fn get_local_llm_status(app: AppHandle) -> Result<LocalLlmStatus, String> {
    tokio::task::spawn_blocking(move || app.state::<AppState>().local_llm.status(&app))
        .await
        .map_err(|e| format!("查询混元状态异常: {e}"))?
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
    tokio::task::spawn_blocking(move || app.state::<AppState>().local_llm.status(&app))
        .await
        .map_err(|e| format!("查询混元状态异常: {e}"))?
}

#[tauri::command]
pub async fn stop_local_hunyuan(app: AppHandle) -> Result<LocalLlmStatus, String> {
    tokio::task::spawn_blocking(move || {
        let st = app.state::<AppState>();
        st.local_llm.stop();
        st.local_llm.status(&app)
    })
    .await
    .map_err(|e| format!("停止混元服务异常: {e}"))?
}

#[tauri::command]
pub async fn delete_local_hunyuan_model(app: AppHandle) -> Result<LocalLlmStatus, String> {
    tokio::task::spawn_blocking(move || app.state::<AppState>().local_llm.delete_model(&app))
        .await
        .map_err(|e| format!("删除混元模型异常: {e}"))?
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

#[tauri::command]
pub async fn test_provider_connection(provider: ProviderConfig) -> Result<String, String> {
    providers::test_connection(&provider).await
}

#[tauri::command]
pub async fn get_rapid_ocr_status(app: AppHandle) -> Result<RapidOcrStatus, String> {
    tokio::task::spawn_blocking(move || app.state::<AppState>().rapid_ocr.status(&app))
        .await
        .map_err(|e| format!("查询 RapidOCR 状态异常: {e}"))?
}

#[tauri::command]
pub async fn install_rapid_ocr(
    app: AppHandle,
    state: State<'_, AppState>,
    mirror: String,
) -> Result<RapidOcrStatus, String> {
    state.rapid_ocr.install(&app, &mirror).await
}

#[tauri::command]
pub async fn stop_rapid_ocr(app: AppHandle) -> Result<RapidOcrStatus, String> {
    tokio::task::spawn_blocking(move || {
        let st = app.state::<AppState>();
        st.rapid_ocr.stop();
        st.rapid_ocr.status(&app)
    })
    .await
    .map_err(|e| format!("停止 RapidOCR 异常: {e}"))?
}

#[tauri::command]
pub async fn delete_rapid_ocr(app: AppHandle) -> Result<RapidOcrStatus, String> {
    tokio::task::spawn_blocking(move || app.state::<AppState>().rapid_ocr.delete(&app))
        .await
        .map_err(|e| format!("删除 RapidOCR 异常: {e}"))?
}
