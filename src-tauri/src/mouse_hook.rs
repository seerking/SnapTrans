/// Global low-level mouse hook (Windows `WH_MOUSE_LL`) for automatic selection-to-translate.
///
/// The hook callback executes in microseconds (atomic coordinate checks + lock-free channel
/// `try_send`), ensuring mouse movement is never stalled.

use tauri::AppHandle;

#[cfg(target_os = "windows")]
pub fn start_mouse_selection_hook(app: AppHandle) {
    use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
    use std::sync::OnceLock;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tauri::Manager;
    use tokio::sync::mpsc;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
        HHOOK, MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP,
    };

    use crate::capture;
    use crate::commands::{self, AppState};

    static SENDER: OnceLock<mpsc::Sender<(i32, i32)>> = OnceLock::new();
    static DOWN_X: AtomicI32 = AtomicI32::new(0);
    static DOWN_Y: AtomicI32 = AtomicI32::new(0);
    static DOWN_MS: AtomicU64 = AtomicU64::new(0);
    static LAST_UP_X: AtomicI32 = AtomicI32::new(0);
    static LAST_UP_Y: AtomicI32 = AtomicI32::new(0);
    static LAST_UP_MS: AtomicU64 = AtomicU64::new(0);

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let msg = wparam.0 as u32;
            let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            let x = info.pt.x;
            let y = info.pt.y;

            if msg == WM_LBUTTONDOWN {
                DOWN_X.store(x, Ordering::Relaxed);
                DOWN_Y.store(y, Ordering::Relaxed);
                DOWN_MS.store(now_ms(), Ordering::Relaxed);
            } else if msg == WM_LBUTTONUP {
                let t = now_ms();
                let dx = (x - DOWN_X.load(Ordering::Relaxed)).abs();
                let dy = (y - DOWN_Y.load(Ordering::Relaxed)).abs();
                let hold_ms = t.saturating_sub(DOWN_MS.load(Ordering::Relaxed));

                let is_drag_select = (dx >= 14 || dy >= 14) && hold_ms >= 80 && hold_ms <= 6000;

                let prev_up_t = LAST_UP_MS.swap(t, Ordering::Relaxed);
                let prev_up_x = LAST_UP_X.swap(x, Ordering::Relaxed);
                let prev_up_y = LAST_UP_Y.swap(y, Ordering::Relaxed);
                let is_double_click = t.saturating_sub(prev_up_t) <= 380
                    && (x - prev_up_x).abs() <= 8
                    && (y - prev_up_y).abs() <= 8;

                if is_drag_select || is_double_click {
                    if let Some(tx) = SENDER.get() {
                        let _ = tx.try_send((x, y));
                    }
                }
            }
        }
        CallNextHookEx(HHOOK::default(), code, wparam, lparam)
    }

    let (tx, mut rx) = mpsc::channel::<(i32, i32)>(4);
    let _ = SENDER.set(tx);

    // Async consumer: only reacts when enabled and outside SnapTrans's own windows
    let app_for_task = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some((_x, _y)) = rx.recv().await {
            // Drain any duplicate queued events
            while rx.try_recv().is_ok() {}

            let state = app_for_task.state::<AppState>();
            let enabled = state
                .config
                .lock()
                .map(|c| c.mouse_selection_translate)
                .unwrap_or(false);
            if !enabled {
                continue;
            }

            // Never trigger when screenshot overlay is active or inside SnapTrans's own windows
            let overlay_visible = app_for_task
                .get_webview_window("overlay")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false);
            if overlay_visible || capture::is_foreground_our_process() {
                continue;
            }

            let _ = commands::capture_selection_text_inner(app_for_task.clone(), true).await;
        }
    });

    // Dedicated OS thread running the minimal Win32 message loop for WH_MOUSE_LL
    std::thread::spawn(move || unsafe {
        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), None, 0);
        if hook.is_err() {
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

#[cfg(not(target_os = "windows"))]
pub fn start_mouse_selection_hook(_app: AppHandle) {}
