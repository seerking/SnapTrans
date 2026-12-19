//! Pure native Win32 Layered Window mini toolbar (pill) for selection actions.
//!
//! Shows translate + copy plus whichever optional actions (explain / polish /
//! summarize / speak) are enabled in config, as a horizontal pill near the
//! selection. Zero WebView2 overhead, per-pixel alpha anti-aliasing, zero
//! focus stealing (`WS_EX_NOACTIVATE`), automatic Light/Dark theme adaptation.
//!
//! Because the window never takes keyboard focus it cannot receive Esc;
//! it closes on outside click (mouse hook), right-click, or auto-hide.

#[cfg(target_os = "windows")]
mod win_impl {
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, AtomicI8, AtomicIsize, AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};
    use tauri::{AppHandle, Manager};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
        ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
        CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_NOCLIP,
        DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_SEMIBOLD, OUT_DEFAULT_PRECIS, TRANSPARENT,
    };
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, LoadCursorW, RegisterClassW,
        SetCursor, SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW,
        HWND_TOPMOST, IDC_ARROW, IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_LBUTTONDOWN, WM_LBUTTONUP,
        WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    use crate::capture;
    use crate::commands::{self, AppState};
    use crate::config::{QuickAction, ThemeMode};

    const WM_MOUSELEAVE: u32 = 0x02A3;
    // Logical geometry (scaled by monitor DPI at show time).
    const MARGIN: f32 = 6.0; // transparent shadow margin around the pill
    const PILL_H: f32 = 34.0;
    const PILL_PAD_X: f32 = 4.0;
    const BUTTON_W: f32 = 50.0;
    const BUTTON_GAP: f32 = 2.0;
    const LOGICAL_H: f32 = MARGIN * 2.0 + PILL_H;

    fn logical_width(button_count: usize) -> f32 {
        let n = button_count.max(2) as f32;
        MARGIN * 2.0 + PILL_PAD_X * 2.0 + n * BUTTON_W + (n - 1.0) * BUTTON_GAP
    }

    /// Buttons currently shown, left to right. Rebuilt from config on every
    /// show: translate + copy always, plus enabled optional actions (2..=6).
    static CURRENT_BUTTONS: Mutex<Vec<QuickAction>> = Mutex::new(Vec::new());

    fn current_buttons() -> Vec<QuickAction> {
        let buttons = CURRENT_BUTTONS
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if buttons.len() >= 2 {
            buttons
        } else {
            vec![QuickAction::Translate, QuickAction::Copy]
        }
    }

    fn refresh_buttons(app: &AppHandle) {
        let actions = app
            .try_state::<AppState>()
            .and_then(|st| st.config.lock().ok().map(|c| c.enabled_quick_actions()))
            .unwrap_or_else(|| vec![QuickAction::Translate, QuickAction::Copy]);
        if let Ok(mut guard) = CURRENT_BUTTONS.lock() {
            *guard = actions;
        }
    }

    /// Hover states: -1 = none, 0..n-1 = button index.
    const HOVER_NONE: i8 = -1;

    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
    static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
    static TOOLBAR_HWND: AtomicIsize = AtomicIsize::new(0);
    static TRACKING_LEAVE: AtomicBool = AtomicBool::new(false);
    static HOVER_STATE: AtomicI8 = AtomicI8::new(HOVER_NONE);
    static CURRENT_W: AtomicU32 = AtomicU32::new(120);
    static CURRENT_H: AtomicU32 = AtomicU32::new(46);

    fn class_name_wide() -> Vec<u16> {
        "SnapTransNativeToolbar\0".encode_utf16().collect()
    }

    fn is_dark_theme(app: &AppHandle) -> bool {
        let mode = app
            .try_state::<AppState>()
            .and_then(|s| s.config.lock().ok().map(|c| c.theme_mode.clone()))
            .unwrap_or(ThemeMode::System);
        match mode {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => {
                let subkey: Vec<u16> =
                    "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
                        .encode_utf16()
                        .collect();
                let value: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
                let mut data: u32 = 1;
                let mut size = size_of::<u32>() as u32;
                let ok = unsafe {
                    RegGetValueW(
                        HKEY_CURRENT_USER,
                        PCWSTR(subkey.as_ptr()),
                        PCWSTR(value.as_ptr()),
                        RRF_RT_REG_DWORD,
                        None,
                        Some(&mut data as *mut u32 as *mut std::ffi::c_void),
                        Some(&mut size),
                    )
                };
                ok.is_ok() && data == 0
            }
        }
    }

    fn monitor_dpi_for_point(x: i32, y: i32) -> u32 {
        use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
        unsafe {
            let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            if hmon.is_invalid() {
                return 96;
            }
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                && dpi_x >= 72
            {
                dpi_x
            } else {
                96
            }
        }
    }

    /// Signed distance to a rounded box centered at `(cx, cy)`.
    fn rounded_box_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
        let qx = (px - cx).abs() - hx + r;
        let qy = (py - cy).abs() - hy + r;
        let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
        let inside = qx.max(qy).min(0.0);
        outside + inside - r
    }

    fn hit_test(px: i32, py: i32, width: u32, height: u32, button_count: usize) -> i8 {
        if button_count < 2 {
            return HOVER_NONE;
        }
        let scale = height as f32 / LOGICAL_H;
        let x = px as f32 + 0.5;
        let y = py as f32 + 0.5;
        let pill_left = MARGIN * scale;
        let pill_top = MARGIN * scale;
        let pill_w = width as f32 - MARGIN * 2.0 * scale;
        let pill_h = PILL_H * scale;
        if x < pill_left || x >= pill_left + pill_w || y < pill_top || y >= pill_top + pill_h {
            return HOVER_NONE;
        }
        let inner_x = x - pill_left - PILL_PAD_X * scale;
        if inner_x < 0.0 {
            return HOVER_NONE;
        }
        let stride = (BUTTON_W + BUTTON_GAP) * scale;
        let idx = (inner_x / stride).floor() as usize;
        if idx >= button_count {
            return HOVER_NONE;
        }
        // Ignore the gap between buttons.
        if inner_x - idx as f32 * stride >= BUTTON_W * scale {
            return HOVER_NONE;
        }
        idx as i8
    }

    #[inline]
    fn blend_over(
        dst_r: f32,
        dst_g: f32,
        dst_b: f32,
        dst_a: f32,
        src_r: f32,
        src_g: f32,
        src_b: f32,
        src_a: f32,
    ) -> (f32, f32, f32, f32) {
        let inv = 1.0 - src_a;
        let out_a = src_a + dst_a * inv;
        if out_a <= 0.0001 {
            return (0.0, 0.0, 0.0, 0.0);
        }
        let out_r = (src_r * src_a + dst_r * dst_a * inv) / out_a;
        let out_g = (src_g * src_a + dst_g * dst_a * inv) / out_a;
        let out_b = (src_b * src_a + dst_b * dst_a * inv) / out_a;
        (out_r, out_g, out_b, out_a)
    }

    fn render_toolbar_premul_bgra(
        width: u32,
        height: u32,
        hover: i8,
        dark: bool,
        buttons: &[QuickAction],
    ) -> Vec<u8> {
        let w = width as usize;
        let h = height as usize;
        let mut pixels = vec![0u8; w * h * 4];
        let scale = height as f32 / LOGICAL_H;
        let pill_cx = width as f32 * 0.5;
        let pill_cy = height as f32 * 0.5;
        let pill_hx = width as f32 * 0.5 - MARGIN * scale;
        let pill_hy = PILL_H * 0.5 * scale;
        let pill_r = pill_hy; // fully rounded ends

        let (fill_r, fill_g, fill_b, fill_a) = if dark {
            (15.0f32, 23.0f32, 42.0f32, 0.94f32) // slate-900
        } else {
            (255.0f32, 255.0f32, 255.0f32, 0.96f32)
        };
        let (border_r, border_g, border_b, border_a) = if dark {
            (71.0f32, 85.0f32, 105.0f32, 0.75f32) // slate-600
        } else {
            (148.0f32, 163.0f32, 184.0f32, 0.55f32) // slate-400
        };

        // Hovered button rect (physical px).
        let hover_rect = if hover >= 0 && (hover as usize) < buttons.len() {
            let left = MARGIN * scale
                + PILL_PAD_X * scale
                + hover as f32 * (BUTTON_W + BUTTON_GAP) * scale;
            Some((
                left + BUTTON_W * 0.5 * scale,
                pill_cy,
                BUTTON_W * 0.5 * scale,
                (PILL_H * 0.5 - 3.0) * scale,
            ))
        } else {
            None
        };

        for y in 0..h {
            for x in 0..w {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let d = rounded_box_sdf(px, py, pill_cx, pill_cy, pill_hx, pill_hy, pill_r);
                let d_shadow = rounded_box_sdf(
                    px,
                    py - 1.6 * scale,
                    pill_cx,
                    pill_cy,
                    pill_hx,
                    pill_hy,
                    pill_r,
                );

                let mut out_r = 0.0f32;
                let mut out_g = 0.0f32;
                let mut out_b = 0.0f32;
                let mut out_a = 0.0f32;

                // Soft drop shadow
                let shadow_spread = 6.0 * scale;
                if d_shadow > -2.0 && d_shadow < shadow_spread {
                    let t = (d_shadow.max(0.0) / shadow_spread).clamp(0.0, 1.0);
                    let sa = (1.0 - t).powi(2) * if dark { 0.38 } else { 0.22 };
                    (out_r, out_g, out_b, out_a) =
                        blend_over(out_r, out_g, out_b, out_a, 2.0, 6.0, 23.0, sa);
                }

                // Pill fill + border
                let fill_cov = (0.5 - d).clamp(0.0, 1.0);
                if fill_cov > 0.0 {
                    let border_cov = ((d + 1.15 * scale).clamp(0.0, 1.0)) * fill_cov;
                    let fr = fill_r * (1.0 - border_cov) + border_r * border_cov;
                    let fg = fill_g * (1.0 - border_cov) + border_g * border_cov;
                    let fb = fill_b * (1.0 - border_cov) + border_b * border_cov;
                    let fa = (fill_a * (1.0 - border_cov) + border_a * border_cov) * fill_cov;
                    (out_r, out_g, out_b, out_a) =
                        blend_over(out_r, out_g, out_b, out_a, fr, fg, fb, fa);
                }

                // Hover highlight
                if let Some((cx, cy, hx, hy)) = hover_rect {
                    let hd = rounded_box_sdf(px, py, cx, cy, hx, hy, 8.0 * scale);
                    let cov = (0.5 - hd).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        (out_r, out_g, out_b, out_a) = blend_over(
                            out_r,
                            out_g,
                            out_b,
                            out_a,
                            14.0,
                            165.0,
                            233.0, // sky-500
                            0.96 * cov,
                        );
                    }
                }

                // Dividers between buttons
                if fill_cov > 0.0 && buttons.len() > 1 {
                    let inner_y = (py - pill_cy).abs();
                    if inner_y < (PILL_H * 0.5 - 8.0) * scale {
                        for i in 1..buttons.len() {
                            let dx = MARGIN * scale
                                + PILL_PAD_X * scale
                                + i as f32 * (BUTTON_W + BUTTON_GAP) * scale
                                - (BUTTON_GAP * 0.5 + 0.5) * scale;
                            let cov = (0.75 * scale - (px - dx).abs()).clamp(0.0, 1.0);
                            if cov > 0.0 {
                                (out_r, out_g, out_b, out_a) = blend_over(
                                    out_r,
                                    out_g,
                                    out_b,
                                    out_a,
                                    border_r,
                                    border_g,
                                    border_b,
                                    0.45 * cov,
                                );
                            }
                        }
                    }
                }

                let idx = (y * w + x) * 4;
                pixels[idx] = (out_b * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = (out_g * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = (out_r * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }

        composite_button_labels(&mut pixels, width, height, hover, dark, scale, buttons);
        pixels
    }

    fn composite_button_labels(
        pixels: &mut [u8],
        width: u32,
        height: u32,
        hover: i8,
        dark: bool,
        scale: f32,
        buttons: &[QuickAction],
    ) {
        let w = width as usize;
        let h = height as usize;
        let font_height = -((13.0 * scale).round() as i32);

        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return;
            };
            if bits.is_null() {
                let _ = DeleteObject(hbm.into());
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return;
            }

            let old_bm = SelectObject(mem_dc, hbm.into());
            let face: Vec<u16> = "Microsoft YaHei UI\0".encode_utf16().collect();
            let hfont = CreateFontW(
                font_height,
                0,
                0,
                0,
                FW_SEMIBOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                PCWSTR(face.as_ptr()),
            );
            let old_font = SelectObject(mem_dc, hfont.into());
            let _ = SetBkMode(mem_dc, TRANSPARENT);
            let _ = SetTextColor(mem_dc, COLORREF(0x00FF_FFFF)); // pure white on black mask

            let mask_slice = std::slice::from_raw_parts_mut(bits as *mut u8, w * h * 4);

            for (i, action) in buttons.iter().enumerate() {
                mask_slice.fill(0);

                let cx = (MARGIN * scale
                    + PILL_PAD_X * scale
                    + i as f32 * (BUTTON_W + BUTTON_GAP) * scale
                    + BUTTON_W * 0.5 * scale)
                    .round() as i32;
                let cy = (height as f32 * 0.5).round() as i32;
                let box_w = (BUTTON_W * scale).round() as i32;
                let box_h = (24.0 * scale).round() as i32;
                let mut rc = RECT {
                    left: cx - box_w / 2,
                    top: cy - box_h / 2,
                    right: cx + box_w / 2,
                    bottom: cy + box_h / 2,
                };
                let mut wide: Vec<u16> = action.label().encode_utf16().collect();
                let _ = DrawTextW(
                    mem_dc,
                    &mut wide,
                    &mut rc,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
                );

                let is_hovered = hover == i as i8;
                let (tr, tg, tb) = if is_hovered {
                    (255.0f32, 255.0f32, 255.0f32)
                } else if i == 0 {
                    if dark {
                        (56.0f32, 189.0f32, 248.0f32) // sky-400
                    } else {
                        (2.0f32, 132.0f32, 199.0f32) // sky-600
                    }
                } else if dark {
                    (226.0f32, 232.0f32, 240.0f32) // slate-200
                } else {
                    (30.0f32, 41.0f32, 59.0f32) // slate-800
                };

                let y0 = (rc.top.max(0) as usize).min(h);
                let y1 = (rc.bottom.max(0) as usize).min(h);
                let x0 = (rc.left.max(0) as usize).min(w);
                let x1 = (rc.right.max(0) as usize).min(w);

                for y in y0..y1 {
                    for x in x0..x1 {
                        let idx = (y * w + x) * 4;
                        let cov = mask_slice[idx + 2] as f32 / 255.0;
                        if cov <= 0.004 {
                            continue;
                        }
                        let da = pixels[idx + 3] as f32 / 255.0;
                        let db = if da > 0.001 {
                            pixels[idx] as f32 / da
                        } else {
                            0.0
                        };
                        let dg = if da > 0.001 {
                            pixels[idx + 1] as f32 / da
                        } else {
                            0.0
                        };
                        let dr = if da > 0.001 {
                            pixels[idx + 2] as f32 / da
                        } else {
                            0.0
                        };
                        let (nr, ng, nb, na) = blend_over(dr, dg, db, da, tr, tg, tb, cov);
                        pixels[idx] = (nb * na).round().clamp(0.0, 255.0) as u8;
                        pixels[idx + 1] = (ng * na).round().clamp(0.0, 255.0) as u8;
                        pixels[idx + 2] = (nr * na).round().clamp(0.0, 255.0) as u8;
                        pixels[idx + 3] = (na * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }

            let _ = SelectObject(mem_dc, old_font);
            let _ = DeleteObject(hfont.into());
            let _ = SelectObject(mem_dc, old_bm);
            let _ = DeleteObject(hbm.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
        }
    }

    fn update_layered_surface(
        hwnd: HWND,
        app: &AppHandle,
        width: u32,
        height: u32,
        hover: i8,
        pos: Option<POINT>,
    ) {
        let dark = is_dark_theme(app);
        let buttons = current_buttons();
        let pixels = render_toolbar_premul_bgra(width, height, hover, dark, &buttons);

        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            if let Ok(hbm) =
                CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                if !bits.is_null() {
                    std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
                    let old_bm = SelectObject(mem_dc, hbm.into());
                    let sz = SIZE {
                        cx: width as i32,
                        cy: height as i32,
                    };
                    let src_pt = POINT { x: 0, y: 0 };
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    let dst_ptr = pos.as_ref().map(|p| p as *const POINT);
                    let _ = UpdateLayeredWindow(
                        hwnd,
                        Some(screen_dc),
                        dst_ptr,
                        Some(&sz),
                        Some(mem_dc),
                        Some(&src_pt),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    );
                    let _ = SelectObject(mem_dc, old_bm);
                }
                let _ = DeleteObject(hbm.into());
            }
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
        }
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
                let h = HOVER_STATE.load(Ordering::Relaxed);
                let cursor_id = if h != HOVER_NONE { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(Some(cur));
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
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
                    if let Some(app) = APP_HANDLE.get() {
                        commands::set_toolbar_hover_paused_inner(app, true);
                    }
                }
                let lx = (lparam.0 & 0xFFFF) as i16 as i32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let width = CURRENT_W.load(Ordering::Relaxed);
                let height = CURRENT_H.load(Ordering::Relaxed);
                let next_hover = hit_test(lx, ly, width, height, current_buttons().len());
                let prev_hover = HOVER_STATE.swap(next_hover, Ordering::SeqCst);
                if prev_hover != next_hover {
                    if let Some(app) = APP_HANDLE.get() {
                        update_layered_surface(hwnd, app, width, height, next_hover, None);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                TRACKING_LEAVE.store(false, Ordering::SeqCst);
                let prev = HOVER_STATE.swap(HOVER_NONE, Ordering::SeqCst);
                if let Some(app) = APP_HANDLE.get() {
                    if prev != HOVER_NONE {
                        let width = CURRENT_W.load(Ordering::Relaxed);
                        let height = CURRENT_H.load(Ordering::Relaxed);
                        update_layered_surface(hwnd, app, width, height, HOVER_NONE, None);
                    }
                    commands::set_toolbar_hover_paused_inner(app, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => LRESULT(0),
            WM_LBUTTONUP => {
                let lx = (lparam.0 & 0xFFFF) as i16 as i32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let width = CURRENT_W.load(Ordering::Relaxed);
                let height = CURRENT_H.load(Ordering::Relaxed);
                let buttons = current_buttons();
                let hit = hit_test(lx, ly, width, height, buttons.len());
                if let Some(app) = APP_HANDLE.get() {
                    commands::hide_toolbar(app);
                    if hit >= 0 && (hit as usize) < buttons.len() {
                        let action = buttons[hit as usize];
                        let app_clone = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let _ = commands::trigger_radial_action_inner(app_clone, action).await;
                        });
                    }
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                if let Some(app) = APP_HANDLE.get() {
                    commands::hide_toolbar(app);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn ensure_window(app: &AppHandle) -> Option<HWND> {
        let _ = APP_HANDLE.set(app.clone());
        let existing = TOOLBAR_HWND.load(Ordering::SeqCst);
        if existing != 0 {
            return Some(HWND(existing as *mut std::ffi::c_void));
        }

        let class_name = class_name_wide();
        if !CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&wc);
            }
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WS_POPUP,
                0,
                0,
                120,
                46,
                None,
                None,
                None,
                None,
            )
            .ok()?
        };

        TOOLBAR_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        Some(hwnd)
    }

    pub fn show_at_on_main_thread(app: &AppHandle, x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
        let hwnd = ensure_window(app)?;
        refresh_buttons(app);
        let button_count = current_buttons().len();
        let dpi = monitor_dpi_for_point(x, y);
        let scale = (dpi as f32 / 96.0).clamp(0.75, 3.0);
        let width = (logical_width(button_count) * scale).round() as u32;
        let height = (LOGICAL_H * scale).round() as u32;
        CURRENT_W.store(width, Ordering::SeqCst);
        CURRENT_H.store(height, Ordering::SeqCst);
        HOVER_STATE.store(HOVER_NONE, Ordering::SeqCst);
        TRACKING_LEAVE.store(false, Ordering::SeqCst);

        // Centered on the selection end point, just below it; flip above
        // when there is no room below, then clamp into the work area.
        let gap = (14.0 * scale).round() as i32;
        let mut px = x - width as i32 / 2;
        let mut py = y + gap;
        if let Some((left, top, right, bottom)) = capture::get_monitor_work_area_for_point(x, y) {
            if py + height as i32 > bottom - 6 {
                py = y - height as i32 - gap;
            }
            px = px.clamp(left + 6, (right - width as i32 - 6).max(left + 6));
            py = py.clamp(top + 6, (bottom - height as i32 - 6).max(top + 6));
        }

        update_layered_surface(
            hwnd,
            app,
            width,
            height,
            HOVER_NONE,
            Some(POINT { x: px, y: py }),
        );
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                px,
                py,
                width as i32,
                height as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                return Some((r.left, r.top, r.right, r.bottom));
            }
        }
        Some((px, py, px + width as i32, py + height as i32))
    }

    pub fn hide_on_main_thread() {
        let raw = TOOLBAR_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            TRACKING_LEAVE.store(false, Ordering::SeqCst);
            HOVER_STATE.store(HOVER_NONE, Ordering::SeqCst);
            unsafe {
                let _ = ShowWindow(HWND(raw as *mut std::ffi::c_void), SW_HIDE);
            }
        }
    }

    pub fn destroy_on_main_thread() {
        let raw = TOOLBAR_HWND.swap(0, Ordering::SeqCst);
        if raw != 0 {
            TRACKING_LEAVE.store(false, Ordering::SeqCst);
            HOVER_STATE.store(HOVER_NONE, Ordering::SeqCst);
            unsafe {
                let _ = DestroyWindow(HWND(raw as *mut std::ffi::c_void));
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod win_impl {
    use tauri::AppHandle;

    pub fn show_at_on_main_thread(
        _app: &AppHandle,
        _x: i32,
        _y: i32,
    ) -> Option<(i32, i32, i32, i32)> {
        None
    }
    pub fn hide_on_main_thread() {}
    pub fn destroy_on_main_thread() {}
}

pub use win_impl::{destroy_on_main_thread, hide_on_main_thread, show_at_on_main_thread};
