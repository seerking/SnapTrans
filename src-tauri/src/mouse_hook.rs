/// Global low-level mouse hook (Windows `WH_MOUSE_LL`) for selection-to-translate.
///
/// Supports `Toolbar` (mini toolbar, default), `Badge`, `Radial`, `Auto`, and `ShortcutOnly` modes.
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
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
    use std::sync::{mpsc as std_mpsc, Mutex, OnceLock};
    use std::time::{Duration, Instant};
    use tauri::{AppHandle, Manager};
    use tokio::sync::mpsc;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetCursorInfo, GetMessageW, LoadCursorW, PeekMessageW,
        PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, CURSORINFO,
        CURSOR_SHOWING, IDC_IBEAM, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_MOUSE_LL,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_QUIT, WM_RBUTTONDOWN,
    };

    use crate::capture;
    use crate::commands::{self, AppState};
    use crate::config::SelectionMode;

    enum MouseAction {
        Down(i32, i32),
        SelectUp(i32, i32, bool),
    }

    static SENDER: OnceLock<mpsc::Sender<MouseAction>> = OnceLock::new();
    static HOOK_CTRL: OnceLock<Mutex<Option<u32>>> = OnceLock::new();
    static DOWN_X: AtomicI32 = AtomicI32::new(0);
    static DOWN_Y: AtomicI32 = AtomicI32::new(0);
    static DOWN_TIME: AtomicU32 = AtomicU32::new(0);
    static DOWN_WAS_IBEAM: AtomicBool = AtomicBool::new(false);
    static IBEAM_HCURSOR: AtomicIsize = AtomicIsize::new(0);
    static LAST_UP_X: AtomicI32 = AtomicI32::new(0);
    static LAST_UP_Y: AtomicI32 = AtomicI32::new(0);
    static LAST_UP_TIME: AtomicU32 = AtomicU32::new(0);

    #[inline]
    unsafe fn is_ibeam_cursor() -> bool {
        let mut ibeam = IBEAM_HCURSOR.load(Ordering::Relaxed);
        if ibeam == 0 {
            if let Ok(cur) = LoadCursorW(None, IDC_IBEAM) {
                ibeam = cur.0 as isize;
                IBEAM_HCURSOR.store(ibeam, Ordering::Relaxed);
            }
        }
        if ibeam == 0 {
            return false;
        }
        let mut ci = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if GetCursorInfo(&mut ci).is_ok() && (ci.flags.0 & CURSOR_SHOWING.0) != 0 {
            ci.hCursor.0 as isize == ibeam
        } else {
            false
        }
    }

    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let msg = wparam.0 as u32;
            if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP || msg == WM_RBUTTONDOWN {
                let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                let x = info.pt.x;
                let y = info.pt.y;
                let t = info.time;

                if msg == WM_LBUTTONDOWN {
                    DOWN_X.store(x, Ordering::Relaxed);
                    DOWN_Y.store(y, Ordering::Relaxed);
                    DOWN_TIME.store(t, Ordering::Relaxed);
                    DOWN_WAS_IBEAM.store(is_ibeam_cursor(), Ordering::Relaxed);
                    if TRIGGER_VISIBLE.load(Ordering::Relaxed) {
                        if let Some(tx) = SENDER.get() {
                            let _ = tx.try_send(MouseAction::Down(x, y));
                        }
                    }
                } else if msg == WM_RBUTTONDOWN {
                    if TRIGGER_VISIBLE.load(Ordering::Relaxed) {
                        if let Some(tx) = SENDER.get() {
                            let _ = tx.try_send(MouseAction::Down(x, y));
                        }
                    }
                } else {
                    let dx = x.saturating_sub(DOWN_X.load(Ordering::Relaxed)).unsigned_abs();
                    let dy = y.saturating_sub(DOWN_Y.load(Ordering::Relaxed)).unsigned_abs();
                    let hold_ms = t.wrapping_sub(DOWN_TIME.load(Ordering::Relaxed));

                    let is_drag_select = (dx >= 14 || dy >= 14) && (80..=6000).contains(&hold_ms);

                    let prev_up_t = LAST_UP_TIME.swap(t, Ordering::Relaxed);
                    let prev_up_x = LAST_UP_X.swap(x, Ordering::Relaxed);
                    let prev_up_y = LAST_UP_Y.swap(y, Ordering::Relaxed);
                    let is_double_click = t.wrapping_sub(prev_up_t) <= 380
                        && x.saturating_sub(prev_up_x).unsigned_abs() <= 8
                        && y.saturating_sub(prev_up_y).unsigned_abs() <= 8;

                    if is_drag_select || is_double_click {
                        let was_ibeam = DOWN_WAS_IBEAM.load(Ordering::Relaxed) || is_ibeam_cursor();
                        if let Some(tx) = SENDER.get() {
                            let _ = tx.try_send(MouseAction::SelectUp(x, y, was_ibeam));
                        }
                    }
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    pub fn ensure_consumer_started(app: AppHandle) {
        let _ = SENDER.get_or_init(|| {
            let (tx, mut rx) = mpsc::channel::<MouseAction>(16);
            let app_for_task = app.clone();
            tauri::async_runtime::spawn(async move {
                let mut last_select_handled = Instant::now() - Duration::from_secs(10);
                while let Some(action) = rx.recv().await {
                    match action {
                        MouseAction::Down(x, y) => {
                            if !commands::is_point_inside_trigger(&app_for_task, x, y) {
                                commands::hide_trigger_badge(&app_for_task);
                            }
                            if !commands::is_point_inside_radial(&app_for_task, x, y) {
                                commands::hide_radial_menu(&app_for_task);
                            }
                            if !commands::is_point_inside_toolbar(&app_for_task, x, y) {
                                commands::hide_toolbar(&app_for_task);
                            }
                        }
                        MouseAction::SelectUp(mut x, mut y, mut was_ibeam) => {
                            // Perf mark: selection mouse-up (dequeued)
                            // -> badge/radial shown; duration only.
                            let selection_at = Instant::now();
                            // Coalesce queued SelectUp bursts (e.g. triple-click or stale backlog)
                            while let Ok(next) = rx.try_recv() {
                                match next {
                                    MouseAction::Down(dx, dy) => {
                                        if !commands::is_point_inside_trigger(&app_for_task, dx, dy)
                                        {
                                            commands::hide_trigger_badge(&app_for_task);
                                        }
                                        if !commands::is_point_inside_radial(&app_for_task, dx, dy)
                                        {
                                            commands::hide_radial_menu(&app_for_task);
                                        }
                                        if !commands::is_point_inside_toolbar(&app_for_task, dx, dy)
                                        {
                                            commands::hide_toolbar(&app_for_task);
                                        }
                                    }
                                    MouseAction::SelectUp(nx, ny, n_ibeam) => {
                                        x = nx;
                                        y = ny;
                                        was_ibeam = was_ibeam || n_ibeam;
                                    }
                                }
                            }
                            if last_select_handled.elapsed() < Duration::from_millis(140) {
                                continue;
                            }
                            last_select_handled = Instant::now();

                            let state = app_for_task.state::<AppState>();
                            let (mode, excluded_apps) = state
                                .config
                                .lock()
                                .map(|c| {
                                    let m = if !c.mouse_selection_translate {
                                        SelectionMode::ShortcutOnly
                                    } else {
                                        c.selection_mode.clone()
                                    };
                                    (m, c.excluded_apps.clone())
                                })
                                .unwrap_or((SelectionMode::ShortcutOnly, Vec::new()));

                            if mode == SelectionMode::ShortcutOnly {
                                continue;
                            }

                            if state.overlay_visible.load(Ordering::Relaxed)
                                || capture::is_foreground_our_process()
                                || capture::is_foreground_blacklisted_for_auto_copy(&excluded_apps)
                            {
                                continue;
                            }

                            // Verify text was actually selected (prevents popping up when dragging blank space,
                            // scrollbars, window titlebars, or empty inputs) without touching the clipboard.
                            tokio::time::sleep(Duration::from_millis(25)).await;
                            let uia_res = tokio::task::spawn_blocking(|| {
                                capture::uia::read_selection(Duration::from_millis(120))
                            })
                            .await
                            .unwrap_or(capture::uia::UiaReadResult::Unavailable);

                            let has_valid_selection = match uia_res {
                                capture::uia::UiaReadResult::Text(_) => true,
                                capture::uia::UiaReadResult::PasswordBlocked
                                | capture::uia::UiaReadResult::EmptySelection => false,
                                capture::uia::UiaReadResult::Unavailable => was_ibeam,
                            };
                            if !has_valid_selection {
                                continue;
                            }

                            match mode {
                                SelectionMode::Toolbar => {
                                    commands::show_toolbar_at(&app_for_task, x, y, Some(selection_at));
                                }
                                SelectionMode::Badge => {
                                    commands::show_trigger_badge_at(&app_for_task, x, y, Some(selection_at));
                                }
                                SelectionMode::Radial => {
                                    commands::show_radial_menu_at(&app_for_task, x, y, Some(selection_at));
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
        let ctrl = HOOK_CTRL.get_or_init(|| Mutex::new(None));
        let Ok(mut guard) = ctrl.lock() else {
            return;
        };

        if enabled {
            if guard.is_some() {
                return;
            }
            let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Option<u32>>(1);
            std::thread::spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                // Force creation of the thread message queue BEFORE publishing tid so PostThreadMessageW never fails
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);

                let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), None, 0) else {
                    let _ = ready_tx.send(None);
                    return;
                };
                let _ = ready_tx.send(Some(tid));

                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let _ = UnhookWindowsHookEx(hook);
            });

            if let Ok(Some(tid)) = ready_rx.recv_timeout(Duration::from_secs(2)) {
                *guard = Some(tid);
            }
        } else if let Some(tid) = guard.take() {
            unsafe {
                for _ in 0..5 {
                    if PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)).is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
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
