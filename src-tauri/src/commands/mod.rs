use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{menu::MenuItem, AppHandle, Emitter, Manager, PhysicalPosition, State, Wry};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

use crate::capture::{self, CapturedScreen, OcrRegion};
use crate::config::{
    self, AppConfig, OcrEngineKind, ProviderConfig, QuickAction, ScreenshotMode, SelectionMode,
    ThemeMode,
};
use crate::local_llm::{LocalLlmManager, LocalLlmStatus};
use crate::mouse_hook;
use crate::native_overlay::{self, OverlayAction, OverlayOptions};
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
    pub radial_anchor: Mutex<Option<(i32, i32)>>,
    pub radial_generation: AtomicU64,
    pub radial_visible: AtomicBool,
    pub radial_hover_paused: AtomicBool,
    pub radial_rect: Mutex<(i32, i32, i32, i32)>,
    pub overlay_visible: AtomicBool,
    pub overlay_opening: AtomicBool,
    pub shortcuts_suspended: AtomicBool,
    pub updating: AtomicBool,
    pub tray_toggle_sel_item: Mutex<Option<Arc<MenuItem<Wry>>>>,
    pub clipboard_watch_notify: Arc<Notify>,
    pub local_llm: LocalLlmManager,
    pub rapid_ocr: RapidOcrManager,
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
        || state.radial_visible.load(Ordering::Relaxed);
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
pub fn show_trigger_badge_at(app: &AppHandle, x: i32, y: i32) {
    hide_radial_menu(app);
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

pub fn show_radial_menu_at(app: &AppHandle, x: i32, y: i32) {
    hide_trigger_badge(app);
    let state = app.state::<AppState>();
    if let Ok(mut guard) = state.radial_anchor.lock() {
        *guard = Some((x, y));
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
        show_radial_menu_at(app, x, y);
    }
}

pub fn close_overlay_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.overlay_visible.store(false, Ordering::SeqCst);
    }
    let _ = app.run_on_main_thread(|| {
        native_overlay::close_on_main_thread();
    });
}

/// Destroys the native Win32 screenshot overlay window cleanly on application exit.
pub fn destroy_overlay_window(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.overlay_visible.store(false, Ordering::SeqCst);
    }
    let _ = app.run_on_main_thread(|| {
        native_overlay::destroy_on_main_thread();
    });
}

pub fn notify_native_overlay_closed(app: &AppHandle) {
    if let Some(state) = app.try_state::<AppState>() {
        state.overlay_visible.store(false, Ordering::SeqCst);
    }
}

pub fn dispatch_native_overlay_action(
    app: AppHandle,
    captured: CapturedScreen,
    region: OcrRegion,
    action: OverlayAction,
) {
    notify_native_overlay_closed(&app);
    tauri::async_runtime::spawn(async move {
        match action {
            OverlayAction::Translate => {
                let _ = run_ocr_on_capture(app, captured, region, false).await;
            }
            OverlayAction::CopyText => {
                let _ = run_ocr_on_capture(app, captured, region, true).await;
            }
            OverlayAction::CopyImage => {
                let app_copy = app.clone();
                let res = tokio::task::spawn_blocking(move || {
                    let (cropped, cw, ch) = captured.crop_bgra8(&region)?;
                    let st = app_copy.state::<AppState>();
                    let _guard = ClipboardSuppressGuard::enter(&st.clipboard_suppress_count);
                    capture::copy_bgra8_to_clipboard(&cropped, cw, ch)?;
                    st.last_clipboard_seq
                        .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);
                    Ok::<(), String>(())
                })
                .await
                .map_err(|e| format!("复制截图线程异常: {e}"))
                .and_then(|r| r);

                if let Err(err) = res {
                    let app_show = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        show_main_window(&app_show);
                    });
                    let _ = app.emit("snaptrans:error", err);
                }
            }
            OverlayAction::SaveImage => {
                let save_dir = app
                    .path()
                    .picture_dir()
                    .or_else(|_| app.path().desktop_dir())
                    .or_else(|_| app.path().document_dir())
                    .map(|p| p.join("SnapTrans"));

                let res = match save_dir {
                    Ok(dir) => tokio::task::spawn_blocking(move || {
                        let (cropped, cw, ch) = captured.crop_bgra8(&region)?;
                        capture::save_bgra8_to_png(&cropped, cw, ch, &dir)
                    })
                    .await
                    .map_err(|e| format!("保存截图线程异常: {e}"))
                    .and_then(|r| r),
                    Err(e) => Err(format!("无法获取系统图片目录: {e}")),
                };

                if let Err(err) = res {
                    let app_show = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        show_main_window(&app_show);
                    });
                    let _ = app.emit("snaptrans:error", err);
                }
            }
        }
    });
}

pub async fn open_screenshot_overlay_async(app: AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if native_overlay::is_active() || state.overlay_visible.load(Ordering::SeqCst) {
        let _ = app.run_on_main_thread(|| {
            native_overlay::focus_on_main_thread();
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

    let (preferred_engine, screenshot_mode) = state
        .config
        .lock()
        .map(|c| (c.ocr_engine.clone(), c.screenshot_mode.clone()))
        .unwrap_or_default();

    // Background pre-warm RapidOCR while user is drawing the selection box
    if preferred_engine == OcrEngineKind::RapidOcr
        && !state.updating.load(Ordering::SeqCst)
        && state.rapid_ocr.is_installed(&app)
    {
        let app_warm = app.clone();
        tokio::task::spawn_blocking(move || {
            let st = app_warm.state::<AppState>();
            st.rapid_ocr.warmup_blocking(&app_warm);
        });
    }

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
        // Brief pause (~1 DWM frame) after hiding our own windows
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let captured = tokio::task::spawn_blocking(capture::capture_virtual_screen)
        .await
        .map_err(|e| format!("截屏任务异常: {e}"))??;

    let options = OverlayOptions {
        instant_ocr: screenshot_mode == ScreenshotMode::Instant,
        copy_only: false,
    };

    let app_ui = app.clone();
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    let _ = app.run_on_main_thread(move || {
        let res = native_overlay::show_on_main_thread(&app_ui, captured, options);
        if res.is_ok() {
            if let Some(st) = app_ui.try_state::<AppState>() {
                st.overlay_visible.store(true, Ordering::SeqCst);
            }
        }
        let _ = tx.send(res);
    });

    rx.await.map_err(|_| "打开截图遮罩超时".to_string())??;
    Ok(())
}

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

    let next_theme = config.theme_mode.clone();

    {
        let mut guard = state
            .config
            .lock()
            .map_err(|e| format!("更新配置锁失败: {e}"))?;
        *guard = config;
    }

    apply_window_theme(&app, &next_theme);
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
    let previous_snapshot = tokio::task::spawn_blocking(capture::clipboard::snapshot)
        .await
        .unwrap_or_default();
    let previous_text = if previous_snapshot.is_empty() {
        app.clipboard().read_text().ok()
    } else {
        None
    };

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

    // Restore original clipboard (all formats including images/HTML/files) after target app processes Ctrl+V
    tokio::time::sleep(Duration::from_millis(150)).await;
    if !previous_snapshot.is_empty() {
        let _ = tokio::task::spawn_blocking(move || capture::clipboard::restore(&previous_snapshot))
            .await;
    } else if let Some(prev) = previous_text {
        let _ = app.clipboard().write_text(prev);
    }
    state
        .last_clipboard_seq
        .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);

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

pub async fn run_ocr_on_capture(
    app: AppHandle,
    captured: CapturedScreen,
    region: OcrRegion,
    copy_only: bool,
) -> Result<String, String> {
    // Anchor main window just below the captured selection box
    let anchor = (
        captured.bounds.x + region.x,
        captured.bounds.y + region.y + region.height as i32,
    );

    let (preferred_engine, remote_url, remote_key) = app
        .state::<AppState>()
        .config
        .lock()
        .map(|c| {
            (
                c.ocr_engine.clone(),
                c.ocr_remote_url.clone(),
                c.ocr_remote_key.clone(),
            )
        })
        .unwrap_or_else(|_| (OcrEngineKind::default(), String::new(), String::new()));

    let crop_res = tokio::task::spawn_blocking(move || captured.crop_bgra8(&region))
        .await
        .map_err(|e| format!("裁剪线程异常: {e}"))
        .and_then(|r| r);

    let ocr_res = match crop_res {
        Err(e) => Err(e),
        Ok((cropped, cw, ch)) => {
            if preferred_engine == OcrEngineKind::RemoteOcr {
                match ocr::remote::recognize_bgra8(&remote_url, &remote_key, &cropped, cw, ch).await
                {
                    Ok(text) if !text.trim().is_empty() => Ok(text),
                    Ok(_) | Err(_) => {
                        let app_for_ocr = app.clone();
                        tokio::task::spawn_blocking(move || {
                            let st = app_for_ocr.state::<AppState>();
                            if !st.updating.load(Ordering::SeqCst)
                                && st.rapid_ocr.is_installed(&app_for_ocr)
                            {
                                if let Ok(text) = st
                                    .rapid_ocr
                                    .recognize_bgra8_blocking(&app_for_ocr, &cropped, cw, ch)
                                {
                                    if !text.trim().is_empty() {
                                        return Ok(text);
                                    }
                                }
                            }
                            ocr::recognize_windows_bgra8(&cropped, cw, ch)
                        })
                        .await
                        .map_err(|e| format!("OCR 线程异常: {e}"))
                        .and_then(|r| r)
                    }
                }
            } else {
                let app_for_ocr = app.clone();
                tokio::task::spawn_blocking(move || {
                    let st = app_for_ocr.state::<AppState>();

                    if preferred_engine == OcrEngineKind::RapidOcr
                        && !st.updating.load(Ordering::SeqCst)
                        && st.rapid_ocr.is_installed(&app_for_ocr)
                    {
                        match st
                            .rapid_ocr
                            .recognize_bgra8_blocking(&app_for_ocr, &cropped, cw, ch)
                        {
                            Ok(text) if !text.trim().is_empty() => return Ok(text),
                            Ok(_) => {
                                // Empty result from RapidOCR: try Windows OCR as a second chance
                                if let Ok(win_text) = ocr::recognize_windows_bgra8(&cropped, cw, ch)
                                {
                                    if !win_text.trim().is_empty() {
                                        return Ok(win_text);
                                    }
                                }
                                return Ok(String::new());
                            }
                            Err(rapid_err) => {
                                eprintln!("RapidOCR failed, falling back to Windows OCR: {rapid_err}");
                                // Seamless fallback to built-in Windows OCR if RapidOCR fails
                                return ocr::recognize_windows_bgra8(&cropped, cw, ch).map_err(
                                    |win_err| format!("{rapid_err}；Windows OCR 兜底失败: {win_err}"),
                                );
                            }
                        }
                    }

                    ocr::recognize_windows_bgra8(&cropped, cw, ch)
                })
                .await
                .map_err(|e| format!("OCR 线程异常: {e}"))
                .and_then(|r| r)
            }
        }
    };

    if copy_only {
        if let Ok(ref text) = ocr_res {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let text_to_copy = trimmed.to_string();
                let state = app.state::<AppState>();
                let _guard = ClipboardSuppressGuard::enter(&state.clipboard_suppress_count);

                let text_for_win = text_to_copy.clone();
                let copy_res = tokio::task::spawn_blocking(move || {
                    capture::clipboard::write_unicode_text(&text_for_win)
                })
                .await
                .map_err(|e| format!("剪贴板写入线程异常: {e}"))
                .and_then(|r| r)
                .or_else(|_| {
                    app.clipboard()
                        .write_text(text_to_copy.clone())
                        .map_err(|e| format!("写入剪贴板失败: {e}"))
                });

                state
                    .last_clipboard_seq
                    .store(capture::get_clipboard_sequence_number(), Ordering::SeqCst);

                let (copied, copy_error) = match copy_res {
                    Ok(()) => (true, None),
                    Err(e) => (false, Some(e)),
                };

                let app_show = app.clone();
                let _ = app.run_on_main_thread(move || {
                    show_main_window_at(&app_show, Some(anchor));
                });

                let _ = app.emit(
                    "snaptrans:ocr-extracted",
                    serde_json::json!({
                        "text": text_to_copy,
                        "copied": copied,
                        "copyError": copy_error,
                    }),
                );
                return Ok(text_to_copy);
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
pub async fn refine_translation_stream(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    source_text: String,
    previous_result: String,
    instruction: String,
    target_lang: String,
    provider_id: String,
) -> Result<(), String> {
    if instruction.trim().is_empty() {
        return Err("请输入精调或追问指令".into());
    }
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

    let mut guard = state
        .active_translation
        .lock()
        .map_err(|e| format!("翻译任务锁异常: {e}"))?;
    if let Some((_, old_handle)) = guard.take() {
        old_handle.abort();
    }

    let req_id_clone = request_id.clone();
    let join_handle = tokio::spawn(async move {
        providers::refine_stream(
            app,
            provider,
            req_id_clone,
            source_text,
            previous_result,
            instruction,
            target_lang,
        )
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
    let anchor = app
        .try_state::<AppState>()
        .and_then(|s| s.radial_anchor.lock().ok().and_then(|g| *g));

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

#[tauri::command]
pub async fn run_action_stream(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    text: String,
    action: QuickAction,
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

    let mut guard = state
        .active_translation
        .lock()
        .map_err(|e| format!("翻译任务锁异常: {e}"))?;
    if let Some((_, old_handle)) = guard.take() {
        old_handle.abort();
    }

    let req_id_clone = request_id.clone();
    let join_handle = tokio::spawn(async move {
        providers::run_action_stream(app, provider, req_id_clone, text, action, target_lang).await;
    });
    *guard = Some((request_id, join_handle.abort_handle()));

    Ok(())
}

#[tauri::command]
pub async fn test_provider_connection(
    state: State<'_, AppState>,
    mut provider: ProviderConfig,
) -> Result<String, String> {
    if provider.api_key.trim().is_empty() && provider.has_api_key {
        if let Ok(guard) = state.config.lock() {
            if let Some(stored) = guard.providers.iter().find(|p| p.id == provider.id) {
                provider.api_key = stored.api_key.clone();
            }
        }
    }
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

#[tauri::command]
pub async fn test_remote_ocr(
    state: State<'_, AppState>,
    base_url: String,
    mut api_key: String,
) -> Result<String, String> {
    if api_key.trim().is_empty() {
        if let Ok(guard) = state.config.lock() {
            if !guard.ocr_remote_key.trim().is_empty() {
                api_key = guard.ocr_remote_key.clone();
            }
        }
    }
    ocr::remote::test_connection(&base_url, &api_key).await
}

/// Extracts text from a Base64-encoded PNG image (pasted, dragged, or chosen from disk)
/// using the user's configured OCR engine with automatic local fallback.
#[tauri::command]
pub async fn ocr_image_base64(app: AppHandle, image_base64: String) -> Result<String, String> {
    let (preferred_engine, remote_url, remote_key) = app
        .state::<AppState>()
        .config
        .lock()
        .map(|c| {
            (
                c.ocr_engine.clone(),
                c.ocr_remote_url.clone(),
                c.ocr_remote_key.clone(),
            )
        })
        .unwrap_or_else(|_| (OcrEngineKind::default(), String::new(), String::new()));

    let mut primary_err: Option<String> = None;

    if preferred_engine == OcrEngineKind::RemoteOcr {
        match ocr::remote::recognize_base64(&remote_url, &remote_key, &image_base64).await {
            Ok(text) if !text.trim().is_empty() => return Ok(text),
            Ok(_) => {}
            Err(err) => {
                eprintln!("Remote OCR failed on image, falling back to local OCR: {err}");
                primary_err = Some(err);
            }
        }
    }

    let app_for_ocr = app.clone();
    tokio::task::spawn_blocking(move || {
        let st = app_for_ocr.state::<AppState>();
        let mut rapid_err: Option<String> = None;

        if (preferred_engine == OcrEngineKind::RapidOcr
            || preferred_engine == OcrEngineKind::RemoteOcr)
            && !st.updating.load(Ordering::SeqCst)
            && st.rapid_ocr.is_installed(&app_for_ocr)
        {
            match st
                .rapid_ocr
                .recognize_base64_blocking(&app_for_ocr, &image_base64)
            {
                Ok(text) if !text.trim().is_empty() => return Ok(text),
                Ok(_) => {}
                Err(err) => {
                    eprintln!("RapidOCR failed on image, falling back to Windows OCR: {err}");
                    rapid_err = Some(err);
                }
            }
        }

        let png_bytes = ocr::decode_base64(&image_base64)?;
        let (bgra, w, h) = ocr::decode_png_to_bgra8(&png_bytes)?;
        match ocr::recognize_windows_bgra8(&bgra, w, h) {
            Ok(text) => Ok(text),
            Err(win_err) => {
                if let Some(err) = rapid_err.or(primary_err) {
                    Err(format!("{err}；Windows OCR 兜底失败: {win_err}"))
                } else {
                    Err(win_err)
                }
            }
        }
    })
    .await
    .map_err(|e| format!("图片 OCR 线程异常: {e}"))?
}
