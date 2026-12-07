/// Global low-level mouse hook (Windows `WH_MOUSE_LL`) for selection-to-translate.
///
/// Supports `Badge` (non-activating floating icon near cursor), `Auto`, and `ShortcutOnly` modes.
/// Automatically hides the floating badge when the user clicks elsewhere.

use tauri::AppHandle;

#[cfg(target_os = "windows")]
pub fn start_mouse_selection_hook(app: AppHandle) {
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::OnceLock;
    use tauri::Manager;
    use tokio::sync::mpsc;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, HHOOK, MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP,
    };

    use crate::capture;
    use crate::commands::{self, AppState};
    use crate::config::SelectionMode;

    enum MouseAction {
        Down(i32, i32),
        SelectUp(i32, i32),
    }

    static SENDER: OnceLock<mpsc::Sender<MouseAction>> = OnceLock::new();
    static DOWN_X: AtomicI32 = AtomicI32::new(0);
    static DOWN_Y: AtomicI32 = AtomicI32::new(0);
    static DOWN_TIME: AtomicU32 = AtomicU32::new(0);
    static LAST_UP_X: AtomicI32 = AtomicI32::new(0);
    static LAST_UP_Y: AtomicI32 = AtomicI32::new(0);
    static LAST_UP_TIME: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let msg = wparam.0 as u32;
            let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            let x = info.pt.x;
            let y = info.pt.y;
            let t = info.time;

            if msg == WM_LBUTTONDOWN {
                DOWN_X.store(x, Ordering::Relaxed);
                DOWN_Y.store(y, Ordering::Relaxed);
                DOWN_TIME.store(t, Ordering::Relaxed);
                if let Some(tx) = SENDER.get() {
                    let _ = tx.try_send(MouseAction::Down(x, y));
                }
            } else if msg == WM_LBUTTONUP {
                let dx = (x - DOWN_X.load(Ordering::Relaxed)).abs();
                let dy = (y - DOWN_Y.load(Ordering::Relaxed)).abs();
                let hold_ms = t.wrapping_sub(DOWN_TIME.load(Ordering::Relaxed));

                let is_drag_select = (dx >= 14 || dy >= 14) && (80..=6000).contains(&hold_ms);

                let prev_up_t = LAST_UP_TIME.swap(t, Ordering::Relaxed);
                let prev_up_x = LAST_UP_X.swap(x, Ordering::Relaxed);
                let prev_up_y = LAST_UP_Y.swap(y, Ordering::Relaxed);
                let is_double_click = t.wrapping_sub(prev_up_t) <= 380
                    && (x - prev_up_x).abs() <= 8
                    && (y - prev_up_y).abs() <= 8;

                if is_drag_select || is_double_click {
                    if let Some(tx) = SENDER.get() {
                        let _ = tx.try_send(MouseAction::SelectUp(x, y));
                    }
                }
            }
        }
        CallNextHookEx(HHOOK::default(), code, wparam, lparam)
    }

    let (tx, mut rx) = mpsc::channel::<MouseAction>(8);
    let _ = SENDER.set(tx);

    let app_for_task = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(action) = rx.recv().await {
            match action {
                MouseAction::Down(x, y) => {
                    // Dismiss floating badge immediately if user clicks outside it
                    if !commands::is_point_inside_trigger(&app_for_task, x, y) {
                        commands::hide_trigger_badge(&app_for_task);
                    }
                }
                MouseAction::SelectUp(x, y) => {
                    let state = app_for_task.state::<AppState>();
                    let mode = state
                        .config
                        .lock()
                        .map(|c| {
                            if !c.mouse_selection_translate {
                                SelectionMode::ShortcutOnly
                            } else {
                                c.selection_mode.clone()
                            }
                        })
                        .unwrap_or(SelectionMode::ShortcutOnly);

                    if mode == SelectionMode::ShortcutOnly {
                        continue;
                    }

                    let overlay_visible = app_for_task
                        .get_webview_window("overlay")
                        .and_then(|w| w.is_visible().ok())
                        .unwrap_or(false);
                    if overlay_visible
                        || capture::is_foreground_our_process()
                        || capture::is_foreground_blacklisted_for_auto_copy()
                    {
                        continue;
                    }

                    match mode {
                        SelectionMode::Badge => {
                            commands::show_trigger_badge_at(&app_for_task, x, y);
                        }
                        SelectionMode::Auto => {
                            let _ = commands::capture_selection_text_inner(
                                app_for_task.clone(),
                                true,
                                Some((x, y)),
                            )
                            .await;
                        }
                        SelectionMode::ShortcutOnly => {}
                    }
                }
            }
        }
    });

    std::thread::spawn(move || unsafe {
        let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), None, 0) else {
            return;
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
    });
}

#[cfg(not(target_os = "windows"))]
pub fn start_mouse_selection_hook(_app: AppHandle) {}
