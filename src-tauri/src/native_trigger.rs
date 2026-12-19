//! Pure native Win32 Layered Window floating trigger badge (`36x36` logical px).
//!
//! Replaces the dedicated `trigger` WebView2 window, saving ~25-40 MB RAM at idle
//! and reducing popup latency to < 1 ms with zero focus stealing.

use tauri::AppHandle;

#[cfg(target_os = "windows")]
mod win_impl {
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::OnceLock;
    use tauri::{AppHandle, Manager};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
        SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        BLENDFUNCTION, DIB_RGB_COLORS,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, LoadCursorW,
        RegisterClassW, SetCursor, SetWindowPos, ShowWindow, UpdateLayeredWindow,
        CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR,
        WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    const WM_MOUSELEAVE: u32 = 0x02A3;

    use crate::capture;
    use crate::commands;

    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
    static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
    static TRIGGER_HWND: AtomicIsize = AtomicIsize::new(0);
    static TRACKING_LEAVE: AtomicBool = AtomicBool::new(false);
    static HOVERED: AtomicBool = AtomicBool::new(false);
    static CURRENT_SIZE: AtomicU32 = AtomicU32::new(36);

    fn class_name_wide() -> Vec<u16> {
        "SnapTransNativeTrigger\0".encode_utf16().collect()
    }

    /// Computes signed distance to a rounded box centered at `(0, 0)` with half-extents `(hx, hy)` and corner radius `r`.
    fn rounded_box_sdf(px: f32, py: f32, hx: f32, hy: f32, r: f32) -> f32 {
        let qx = px.abs() - hx + r;
        let qy = py.abs() - hy + r;
        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
        let inside = qx.max(qy).min(0.0);
        outside + inside - r
    }

    /// Renders a crisp, anti-aliased premultiplied BGRA8 badge with rounded card, subtle shadow, and app icon.
    fn render_badge_premul_bgra(app: &AppHandle, size: u32, hovered: bool) -> Vec<u8> {
        let s = size as usize;
        let mut pixels = vec![0u8; s * s * 4];
        let half = (size as f32) * 0.5;
        let margin = (size as f32) * 0.08;
        let hx = half - margin;
        let hy = half - margin;
        let radius = (size as f32) * 0.28;

        // 1. Draw subtle drop shadow + rounded translucent white/sky card + crisp 1px border
        for y in 0..s {
            for x in 0..s {
                let cx = (x as f32 + 0.5) - half;
                let cy = (y as f32 + 0.5) - half;

                let d = rounded_box_sdf(cx, cy, hx, hy, radius);
                let d_shadow = rounded_box_sdf(cx, cy - 1.2, hx, hy, radius);

                let mut out_r = 0.0f32;
                let mut out_g = 0.0f32;
                let mut out_b = 0.0f32;
                let mut out_a = 0.0f32;

                // Soft shadow outside box
                if d_shadow < 3.0 {
                    let sa = ((1.0 - (d_shadow.max(0.0) / 3.0)).powi(2)) * 0.24;
                    out_r = 15.0;
                    out_g = 23.0;
                    out_b = 42.0;
                    out_a = sa;
                }

                // Anti-aliased card fill
                let fill_cov = (0.5 - d).clamp(0.0, 1.0);
                if fill_cov > 0.0 {
                    let border_cov = ((d + 1.4).clamp(0.0, 1.0)) * fill_cov;
                    let (br, bg, bb, ba) = if hovered {
                        (14.0f32, 165.0f32, 233.0f32, 0.95f32) // sky-500 hover ring
                    } else {
                        (148.0f32, 163.0f32, 184.0f32, 0.55f32) // subtle slate border
                    };
                    let (fr, fg, fb, fa) = if hovered {
                        (240.0f32, 249.0f32, 255.0f32, 0.98f32)
                    } else {
                        (255.0f32, 255.0f32, 255.0f32, 0.96f32)
                    };

                    let r = fr * (1.0 - border_cov) + br * border_cov;
                    let g = fg * (1.0 - border_cov) + bg * border_cov;
                    let b = fb * (1.0 - border_cov) + bb * border_cov;
                    let a = (fa * (1.0 - border_cov) + ba * border_cov) * fill_cov;

                    // Alpha-over composite onto shadow
                    let inv = 1.0 - a;
                    let comb_a = a + out_a * inv;
                    if comb_a > 0.0001 {
                        out_r = (r * a + out_r * out_a * inv) / comb_a;
                        out_g = (g * a + out_g * out_a * inv) / comb_a;
                        out_b = (b * a + out_b * out_a * inv) / comb_a;
                        out_a = comb_a;
                    }
                }

                let idx = (y * s + x) * 4;
                pixels[idx] = (out_b * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = (out_g * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = (out_r * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }

        // 2. Composite SnapTrans icon centered inside the card using bilinear sampling
        if let Some(icon) = app.default_window_icon() {
            let iw = icon.width() as usize;
            let ih = icon.height() as usize;
            let rgba = icon.rgba();
            if iw > 0 && ih > 0 && rgba.len() >= iw * ih * 4 {
                let pad = ((size as f32) * 0.21).round() as usize;
                let dst_dim = s.saturating_sub(pad * 2).max(1);
                let icon_half = (dst_dim as f32) * 0.5;
                let icon_r = (dst_dim as f32) * 0.22;

                for dy in 0..dst_dim {
                    let sy_f = if dst_dim > 1 {
                        (dy as f32) * ((ih - 1) as f32) / ((dst_dim - 1) as f32)
                    } else {
                        0.0
                    };
                    let y0 = (sy_f.floor() as usize).min(ih - 1);
                    let y1 = (y0 + 1).min(ih - 1);
                    let wy = sy_f - y0 as f32;
                    let wy0 = 1.0 - wy;

                    for dx in 0..dst_dim {
                        // Rounded corner mask for the inner icon
                        let mask_d = rounded_box_sdf(
                            (dx as f32 + 0.5) - icon_half,
                            (dy as f32 + 0.5) - icon_half,
                            icon_half,
                            icon_half,
                            icon_r,
                        );
                        let mask = (0.5 - mask_d).clamp(0.0, 1.0);
                        if mask <= 0.0 {
                            continue;
                        }

                        let sx_f = if dst_dim > 1 {
                            (dx as f32) * ((iw - 1) as f32) / ((dst_dim - 1) as f32)
                        } else {
                            0.0
                        };
                        let x0 = (sx_f.floor() as usize).min(iw - 1);
                        let x1 = (x0 + 1).min(iw - 1);
                        let wx = sx_f - x0 as f32;
                        let wx0 = 1.0 - wx;

                        let i00 = (y0 * iw + x0) * 4;
                        let i10 = (y0 * iw + x1) * 4;
                        let i01 = (y1 * iw + x0) * 4;
                        let i11 = (y1 * iw + x1) * 4;

                        let sample = |c: usize| -> f32 {
                            let top = rgba[i00 + c] as f32 * wx0 + rgba[i10 + c] as f32 * wx;
                            let bot = rgba[i01 + c] as f32 * wx0 + rgba[i11 + c] as f32 * wx;
                            top * wy0 + bot * wy
                        };

                        let sr = sample(0);
                        let sg = sample(1);
                        let sb = sample(2);
                        let sa = (sample(3) / 255.0) * mask;

                        let idx = ((pad + dy) * s + (pad + dx)) * 4;
                        let dst_b = pixels[idx] as f32;
                        let dst_g = pixels[idx + 1] as f32;
                        let dst_r = pixels[idx + 2] as f32;
                        let dst_a = pixels[idx + 3] as f32 / 255.0;

                        let inv = 1.0 - sa;
                        let out_a = sa + dst_a * inv;
                        pixels[idx] = (sb * sa + dst_b * inv).round().clamp(0.0, 255.0) as u8;
                        pixels[idx + 1] = (sg * sa + dst_g * inv).round().clamp(0.0, 255.0) as u8;
                        pixels[idx + 2] = (sr * sa + dst_r * inv).round().clamp(0.0, 255.0) as u8;
                        pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }

        pixels
    }

    unsafe fn paint_layered(hwnd: HWND, app: &AppHandle, size: u32, pos: Option<(i32, i32)>, hovered: bool) {
        let pixels = render_badge_premul_bgra(app, size, hovered);
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return;
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Ok(hbmp) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) {
            if !bits_ptr.is_null() {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr(),
                    bits_ptr as *mut u8,
                    pixels.len(),
                );
                let old = SelectObject(mem_dc, hbmp.into());
                let pt_src = POINT { x: 0, y: 0 };
                let sz = SIZE {
                    cx: size as i32,
                    cy: size as i32,
                };
                let pt_dst = pos.map(|(x, y)| POINT { x, y });
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    Some(screen_dc),
                    pt_dst.as_ref().map(|p| p as *const POINT),
                    Some(&sz),
                    Some(mem_dc),
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                SelectObject(mem_dc, old);
            }
            let _ = DeleteObject(hbmp.into());
        }

        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(Some(cursor));
                }
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                if !TRACKING_LEAVE.swap(true, Ordering::SeqCst) {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                if !HOVERED.swap(true, Ordering::SeqCst) {
                    if let Some(app) = APP_HANDLE.get() {
                        commands::set_trigger_hover_paused_inner(app, true);
                        let sz = CURRENT_SIZE.load(Ordering::Relaxed);
                        paint_layered(hwnd, app, sz, None, true);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                TRACKING_LEAVE.store(false, Ordering::SeqCst);
                if HOVERED.swap(false, Ordering::SeqCst) {
                    if let Some(app) = APP_HANDLE.get() {
                        commands::set_trigger_hover_paused_inner(app, false);
                        let sz = CURRENT_SIZE.load(Ordering::Relaxed);
                        paint_layered(hwnd, app, sz, None, false);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => LRESULT(0),
            WM_LBUTTONUP => {
                if let Some(app) = APP_HANDLE.get() {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = commands::trigger_selection_from_badge_inner(handle).await;
                    });
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                if let Some(app) = APP_HANDLE.get() {
                    commands::expand_radial_from_badge(app);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn ensure_hwnd(app: &AppHandle) -> Option<HWND> {
        let _ = APP_HANDLE.set(app.clone());
        let existing = TRIGGER_HWND.load(Ordering::SeqCst);
        if existing != 0 {
            return Some(HWND(existing as *mut _));
        }

        let class_w = class_name_wide();
        unsafe {
            if !CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(wnd_proc),
                    lpszClassName: PCWSTR(class_w.as_ptr()),
                    ..Default::default()
                };
                RegisterClassW(&wc);
            }

            let Ok(hwnd) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PCWSTR(class_w.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                36,
                36,
                None,
                None,
                None,
                None,
            ) else {
                return None;
            };

            TRIGGER_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            Some(hwnd)
        }
    }

    pub fn show_at_on_main_thread(
        app: &AppHandle,
        x: i32,
        y: i32,
    ) -> Option<(i32, i32, i32, i32)> {
        let hwnd = ensure_hwnd(app)?;
        TRACKING_LEAVE.store(false, Ordering::SeqCst);
        HOVERED.store(false, Ordering::SeqCst);

        // Scale 36 logical px cleanly based on main window scale factor if available
        let scale = app
            .get_webview_window("main")
            .and_then(|w| w.scale_factor().ok())
            .unwrap_or(1.0)
            .clamp(1.0, 3.0);
        let size = (36.0 * scale).round() as u32;
        CURRENT_SIZE.store(size, Ordering::Relaxed);

        let size_i = size as i32;
        let (mut px, mut py) = (x + 12, y + 12);
        if let Some((left, top, right, bottom)) = capture::get_monitor_work_area_for_point(x, y) {
            if px + size_i > right - 6 {
                px = (x - size_i - 12).max(left + 6);
            }
            if py + size_i > bottom - 6 {
                py = (y - size_i - 12).max(top + 6);
            }
        }

        unsafe {
            paint_layered(hwnd, app, size, Some((px, py)), false);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                px,
                py,
                size_i,
                size_i,
                SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOMOVE | SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok() {
                Some((rc.left, rc.top, rc.right, rc.bottom))
            } else {
                Some((px, py, px + size_i, py + size_i))
            }
        }
    }

    pub fn hide_on_main_thread() {
        TRACKING_LEAVE.store(false, Ordering::SeqCst);
        HOVERED.store(false, Ordering::SeqCst);
        let raw = TRIGGER_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = ShowWindow(HWND(raw as *mut _), SW_HIDE);
            }
        }
    }

    pub fn destroy_on_main_thread() {
        TRACKING_LEAVE.store(false, Ordering::SeqCst);
        HOVERED.store(false, Ordering::SeqCst);
        let raw = TRIGGER_HWND.swap(0, Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(raw as *mut _));
            }
        }
    }
}

pub fn show_at_on_main_thread(app: &AppHandle, x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    #[cfg(target_os = "windows")]
    {
        win_impl::show_at_on_main_thread(app, x, y)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, x, y);
        None
    }
}

pub fn hide_on_main_thread() {
    #[cfg(target_os = "windows")]
    win_impl::hide_on_main_thread();
}

pub fn destroy_on_main_thread() {
    #[cfg(target_os = "windows")]
    win_impl::destroy_on_main_thread();
}
