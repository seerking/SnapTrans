/// Global low-level mouse hook (Windows `WH_MOUSE_LL`) for selection-to-translate.
///
/// Supports `Badge` (non-activating floating icon near cursor), `Auto`, and `ShortcutOnly` modes.
/// - Dynamically installs/uninstalls `WH_MOUSE_LL` when switching between active and `ShortcutOnly` modes.
/// - Uses an atomic `TRIGGER_VISIBLE` fast-path so `WM_LBUTTONDOWN` performs zero IPC/UI calls
///   when the floating badge is hidden.

use std::sync::atomic::{AtomicBool, Ordering};
use tauri::AppHandle;

static TRIGGER_VISIBLE: AtomicBool = AtomicBool::new(false);

pub fn set_trigger_visible_flag(visible: bool) {
    TRIGGER_VISIBLE.store(visible, Ordering::SeqCst);
}

#[cfg(target_os = "windows")]
mod win_hook {
    use super::TRIGGER_VISIBLE;
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::OnceLock;
    use tauri::{AppHandle, Manager};
    use tokio::sync::mpsc;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
        TranslateMessage, UnhookWindowsHookEx, HHOOK, MSG, MSLLHOOKSTRUCT, WH_MOUSE_LL,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_QUIT,
    };

    use crate::capture;
    use crate::commands::{self, AppState};
    use crate::config::SelectionMode;

    enum MouseAction {
        Down(i32, i32),
        SelectUp(i32, i32),
    }

    static SENDER: OnceLock<mpsc::Sender<MouseAction>> = OnceLock::new();
    static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
    static DOWN_X: AtomicI32 = AtomicI32::new(0);
    static DOWN_Y: AtomicI32 = AtomicI32::new(0);
    static DOWN_TIME: AtomicU32 = AtomicU32::new(0);
    static LAST_UP_X: AtomicI32 = AtomicI32::new(0);
    static LAST_UP_Y: AtomicI32 = AtomicI32::new(0);
    static LAST_UP_TIME: AtomicU32 = AtomicU32::new(0);

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let msg = wparam.0 as u32;
            if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP {
                let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                let x = info.pt.x;
                let y = info.pt.y;
                let t = info.time;

                if msg == WM_LBUTTONDOWN {
                    DOWN_X.store(x, Ordering::Relaxed);
                    DOWN_Y.store(y, Ordering::Relaxed);
                    DOWN_TIME.store(t, Ordering::Relaxed);
                    // Only notify consumer when the floating badge is actually visible
                    if TRIGGER_VISIBLE.load(Ordering::Relaxed) {
                        if let Some(tx) = SENDER.get() {
                            let _ = tx.try_send(MouseAction::Down(x, y));
                        }
                    }
                } else {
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
        }
        CallNextHookEx(HHOOK::default(), code, wparam, lparam)
    }

    pub fn ensure_consumer_started(app: AppHandle) {
        let _ = SENDER.get_or_init(|| {
            let (tx, mut rx) = mpsc::channel::<MouseAction>(16);
            let app_for_task = app.clone();
            tauri::async_runtime::spawn(async move {
                while let Some(action) = rx.recv().await {
                    match action {
                        MouseAction::Down(x, y) => {
                            // Pure in-memory bounds check; zero cross-thread WebviewWindow calls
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

                            if state.overlay_visible.load(Ordering::Relaxed)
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
            tx
        });
    }

    pub fn set_enabled(app: AppHandle, enabled: bool) {
        ensure_consumer_started(app);

        if enabled {
            if HOOK_THREAD_ID.load(Ordering::SeqCst) != 0 {
                return;
            }
            std::thread::spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                if HOOK_THREAD_ID
                    .compare_exchange(0, tid, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return;
                }
                let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), None, 0) else {
                    HOOK_THREAD_ID.store(0, Ordering::SeqCst);
                    return;
                };
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
                let _ = HOOK_THREAD_ID.compare_exchange(tid, 0, Ordering::SeqCst, Ordering::SeqCst);
            });
        } else {
            let tid = HOOK_THREAD_ID.swap(0, Ordering::SeqCst);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

pub fn start_mouse_selection_hook(app: AppHandle, enabled: bool) {
    #[cfg(target_os = "windows")]
    win_hook::set_enabled(app, enabled);
    #[cfg(not(target_os = "windows"))]
    let _ = (app, enabled);
}

pub fn set_mouse_hook_enabled(app: AppHandle, enabled: bool) {
    #[cfg(target_os = "windows")]
    win_hook::set_enabled(app, enabled);
    #[cfg(not(target_os = "windows"))]
    let _ = (app, enabled);
}
