use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

use super::ocr_cmd::run_ocr_on_capture;
use super::window::show_main_window;
use super::{AppState, BoolResetGuard, ClipboardSuppressGuard};
use crate::capture::{self, CapturedScreen, OcrRegion};
use crate::config::{OcrEngineKind, ScreenshotMode};
use crate::mouse_hook;
use crate::native_overlay::{self, OverlayAction, OverlayOptions};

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
