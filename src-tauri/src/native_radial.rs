//! Pure native Win32 Layered Window circular quick-action panel (2-6 sectors,
//! built from the enabled quick actions in config) (`220x220` logical px).
//!
//! Zero WebView2 overhead, < 1 ms popup latency, per-pixel alpha anti-aliasing, natural
//! click-through outside the circle, zero focus stealing (`WS_EX_NOACTIVATE`), and automatic
//! Light/Dark theme adaptation.

#[cfg(target_os = "windows")]
mod win_impl {
    use std::f32::consts::PI;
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
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowRect, LoadCursorW,
        RegisterClassW, SetCursor, SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_HREDRAW,
        CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, IDC_HAND, MA_NOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    use crate::capture;
    use crate::commands::{self, AppState};
    use crate::config::{QuickAction, ThemeMode};

    const WM_MOUSELEAVE: u32 = 0x02A3;
    const LOGICAL_SIZE: f32 = 220.0;

    /// Sectors currently shown, clockwise from 12 o'clock (-90 deg).
    /// Rebuilt from config on every show: translate + copy always, plus the
    /// optional actions the user left enabled (2..=6 sectors, equal angles).
    static CURRENT_SECTORS: Mutex<Vec<QuickAction>> = Mutex::new(Vec::new());

    fn current_sectors() -> Vec<QuickAction> {
        let sectors = CURRENT_SECTORS
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if sectors.len() >= 2 {
            sectors
        } else {
            vec![QuickAction::Translate, QuickAction::Copy]
        }
    }

    fn refresh_sectors(app: &AppHandle) {
        let actions = app
            .try_state::<AppState>()
            .and_then(|st| st.config.lock().ok().map(|c| c.enabled_quick_actions()))
            .unwrap_or_else(|| vec![QuickAction::Translate, QuickAction::Copy]);
        if let Ok(mut guard) = CURRENT_SECTORS.lock() {
            *guard = actions;
        }
    }

    /// Hover states: -1 = none, -2 = center hub (close), 0..n-1 = sector index.
    const HOVER_NONE: i8 = -1;
    const HOVER_CENTER: i8 = -2;

    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
    static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
    static RADIAL_HWND: AtomicIsize = AtomicIsize::new(0);
    static TRACKING_LEAVE: AtomicBool = AtomicBool::new(false);
    static HOVER_STATE: AtomicI8 = AtomicI8::new(HOVER_NONE);
    static CURRENT_SIZE: AtomicU32 = AtomicU32::new(220);

    fn class_name_wide() -> Vec<u16> {
        "SnapTransNativeRadial\0".encode_utf16().collect()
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

    fn hit_test(px: i32, py: i32, size: u32, sector_count: usize) -> i8 {
        let half = (size as f32) * 0.5;
        let dx = (px as f32 + 0.5) - half;
        let dy = (py as f32 + 0.5) - half;
        let dist = (dx * dx + dy * dy).sqrt();
        let r_out = (size as f32) * 0.455;
        let r_inner = (size as f32) * 0.175;
        let r_hub = (size as f32) * 0.15;

        if dist <= r_hub {
            return HOVER_CENTER;
        }
        if dist >= r_inner && dist <= r_out && sector_count >= 2 {
            // Sector 0 centered at -PI/2 (12 o'clock); sectors split the
            // circle evenly (span = 2*PI / sector_count).
            let span = 2.0 * PI / sector_count as f32;
            let angle = dy.atan2(dx);
            let shifted = (angle + PI * 0.5 + span * 0.5).rem_euclid(2.0 * PI);
            let idx = ((shifted / span).floor() as usize).min(sector_count - 1);
            return idx as i8;
        }
        HOVER_NONE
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

    fn render_radial_premul_bgra(
        app: &AppHandle,
        size: u32,
        hover: i8,
        dark: bool,
        sectors: &[QuickAction],
    ) -> Vec<u8> {
        let s = size as usize;
        let mut pixels = vec![0u8; s * s * 4];
        let half = (size as f32) * 0.5;
        let scale = (size as f32) / LOGICAL_SIZE;

        let r_out = (size as f32) * 0.455;
        let r_inner = (size as f32) * 0.175;
        let r_hub = (size as f32) * 0.15;
        let divider_half = 1.15 * scale;

        // Theme palette
        let (ring_r, ring_g, ring_b, ring_a) = if dark {
            (15.0f32, 23.0f32, 42.0f32, 0.94f32) // slate-900
        } else {
            (255.0f32, 255.0f32, 255.0f32, 0.96f32)
        };
        let (border_r, border_g, border_b, border_a) = if dark {
            (71.0f32, 85.0f32, 105.0f32, 0.75f32) // slate-600
        } else {
            (148.0f32, 163.0f32, 184.0f32, 0.55f32) // slate-400
        };
        let (hub_r, hub_g, hub_b, hub_a) = if hover == HOVER_CENTER {
            if dark {
                (51.0f32, 65.0f32, 85.0f32, 0.98f32)
            } else {
                (241.0f32, 245.0f32, 249.0f32, 0.98f32)
            }
        } else if dark {
            (30.0f32, 41.0f32, 59.0f32, 0.96f32)
        } else {
            (255.0f32, 255.0f32, 255.0f32, 0.98f32)
        };

        let sector_count = sectors.len().max(2);
        let span = 2.0 * PI / sector_count as f32;

        // 1. Render anti-aliased shadow, ring sectors, dividers, borders, and center hub
        for y in 0..s {
            for x in 0..s {
                let dx = (x as f32 + 0.5) - half;
                let dy = (y as f32 + 0.5) - half;
                let dist = (dx * dx + dy * dy).sqrt();
                let dist_shadow = (dx * dx + (dy - 1.6 * scale).powi(2)).sqrt();

                let mut out_r = 0.0f32;
                let mut out_g = 0.0f32;
                let mut out_b = 0.0f32;
                let mut out_a = 0.0f32;

                // Soft outer drop shadow
                let shadow_spread = 7.0 * scale;
                if dist_shadow > r_out - 2.0 && dist_shadow < r_out + shadow_spread {
                    let t = ((dist_shadow - r_out).max(0.0) / shadow_spread).clamp(0.0, 1.0);
                    let sa = (1.0 - t).powi(2) * if dark { 0.38 } else { 0.22 };
                    (out_r, out_g, out_b, out_a) =
                        blend_over(out_r, out_g, out_b, out_a, 2.0, 6.0, 23.0, sa);
                }

                // Ring sector band
                let outer_cov = (r_out - dist + 0.5).clamp(0.0, 1.0);
                let inner_cov = (dist - r_inner + 0.5).clamp(0.0, 1.0);
                let band_cov = outer_cov * inner_cov;
                if band_cov > 0.0 {
                    let angle = dy.atan2(dx);
                    let shifted = (angle + PI * 0.5 + span * 0.5).rem_euclid(2.0 * PI);
                    let sector_f = shifted / span;
                    let sector_idx = (sector_f.floor() as usize).min(sector_count - 1) as i8;

                    // Distance in pixels to the nearest radial divider line
                    let local_angle = (sector_f - sector_f.floor()) * span;
                    let edge_angle = local_angle.min(span - local_angle);
                    let edge_px = edge_angle * dist;
                    let divider_cov = ((edge_px - divider_half) + 0.5).clamp(0.0, 1.0);

                    let wedge_cov = band_cov * divider_cov;
                    if wedge_cov > 0.0 {
                        let is_hovered = hover == sector_idx;
                        let (mut fr, mut fg, mut fb, mut fa) = if is_hovered {
                            (14.0f32, 165.0f32, 233.0f32, 0.96f32) // sky-500 active petal
                        } else if sector_idx == 0 {
                            // Subtle accent tint on 12-o'clock "翻译" sector
                            if dark {
                                (20.0f32, 39.0f32, 61.0f32, 0.95f32)
                            } else {
                                (240.0f32, 249.0f32, 255.0f32, 0.97f32)
                            }
                        } else {
                            (ring_r, ring_g, ring_b, ring_a)
                        };

                        // Crisp 1px outer & inner ring borders
                        let border_w = 1.15 * scale;
                        let on_outer = (dist - (r_out - border_w)).clamp(0.0, 1.0);
                        let on_inner = ((r_inner + border_w) - dist).clamp(0.0, 1.0);
                        let b_cov = on_outer.max(on_inner);
                        if b_cov > 0.0 && !is_hovered {
                            fr = fr * (1.0 - b_cov) + border_r * b_cov;
                            fg = fg * (1.0 - b_cov) + border_g * b_cov;
                            fb = fb * (1.0 - b_cov) + border_b * b_cov;
                            fa = fa * (1.0 - b_cov) + border_a * b_cov;
                        }

                        (out_r, out_g, out_b, out_a) =
                            blend_over(out_r, out_g, out_b, out_a, fr, fg, fb, fa * wedge_cov);
                    }
                }

                // Center hub circle
                let hub_cov = (r_hub - dist + 0.5).clamp(0.0, 1.0);
                if hub_cov > 0.0 {
                    let b_cov = (dist - (r_hub - 1.15 * scale)).clamp(0.0, 1.0);
                    let fr = hub_r * (1.0 - b_cov) + border_r * b_cov;
                    let fg = hub_g * (1.0 - b_cov) + border_g * b_cov;
                    let fb = hub_b * (1.0 - b_cov) + border_b * b_cov;
                    let fa = (hub_a * (1.0 - b_cov) + border_a * b_cov) * hub_cov;
                    (out_r, out_g, out_b, out_a) =
                        blend_over(out_r, out_g, out_b, out_a, fr, fg, fb, fa);
                }

                let idx = (y * s + x) * 4;
                pixels[idx] = (out_b * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = (out_g * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = (out_r * out_a).round().clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }

        // 2. Composite SnapTrans icon in center hub
        if let Some(icon) = app.default_window_icon() {
            let iw = icon.width() as usize;
            let ih = icon.height() as usize;
            let rgba = icon.rgba();
            if iw > 0 && ih > 0 && rgba.len() >= iw * ih * 4 {
                let icon_dim = ((r_hub * 1.18).round() as usize).max(12);
                let start = (s.saturating_sub(icon_dim)) / 2;
                for dy in 0..icon_dim {
                    let sy_f = if icon_dim > 1 {
                        (dy as f32) * ((ih - 1) as f32) / ((icon_dim - 1) as f32)
                    } else {
                        0.0
                    };
                    let y0 = (sy_f.floor() as usize).min(ih - 1);
                    let y1 = (y0 + 1).min(ih - 1);
                    let wy = sy_f - y0 as f32;
                    let wy0 = 1.0 - wy;

                    for dx in 0..icon_dim {
                        let sx_f = if icon_dim > 1 {
                            (dx as f32) * ((iw - 1) as f32) / ((icon_dim - 1) as f32)
                        } else {
                            0.0
                        };
                        let x0 = (sx_f.floor() as usize).min(iw - 1);
                        let x1 = (x0 + 1).min(iw - 1);
                        let wx = sx_f - x0 as f32;
                        let wx0 = 1.0 - wx;

                        let p00 = (y0 * iw + x0) * 4;
                        let p10 = (y0 * iw + x1) * 4;
                        let p01 = (y1 * iw + x0) * 4;
                        let p11 = (y1 * iw + x1) * 4;
                        let w00 = wx0 * wy0;
                        let w10 = wx * wy0;
                        let w01 = wx0 * wy;
                        let w11 = wx * wy;

                        let sr = rgba[p00] as f32 * w00
                            + rgba[p10] as f32 * w10
                            + rgba[p01] as f32 * w01
                            + rgba[p11] as f32 * w11;
                        let sg = rgba[p00 + 1] as f32 * w00
                            + rgba[p10 + 1] as f32 * w10
                            + rgba[p01 + 1] as f32 * w01
                            + rgba[p11 + 1] as f32 * w11;
                        let sb = rgba[p00 + 2] as f32 * w00
                            + rgba[p10 + 2] as f32 * w10
                            + rgba[p01 + 2] as f32 * w01
                            + rgba[p11 + 2] as f32 * w11;
                        let sa = (rgba[p00 + 3] as f32 * w00
                            + rgba[p10 + 3] as f32 * w10
                            + rgba[p01 + 3] as f32 * w01
                            + rgba[p11 + 3] as f32 * w11)
                            / 255.0;

                        if sa <= 0.001 {
                            continue;
                        }

                        let px = start + dx;
                        let py = start + dy;
                        if px < s && py < s {
                            let idx = (py * s + px) * 4;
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
                            let (nr, ng, nb, na) = blend_over(dr, dg, db, da, sr, sg, sb, sa);
                            pixels[idx] = (nb * na).round().clamp(0.0, 255.0) as u8;
                            pixels[idx + 1] = (ng * na).round().clamp(0.0, 255.0) as u8;
                            pixels[idx + 2] = (nr * na).round().clamp(0.0, 255.0) as u8;
                            pixels[idx + 3] = (na * 255.0).round().clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
        }

        // 3. Render crisp anti-aliased Chinese labels using an offscreen GDI coverage mask
        composite_sector_labels(&mut pixels, size, hover, dark, scale, sectors);

        pixels
    }

    fn composite_sector_labels(
        pixels: &mut [u8],
        size: u32,
        hover: i8,
        dark: bool,
        scale: f32,
        sectors: &[QuickAction],
    ) {
        let s = size as usize;
        let half = (size as f32) * 0.5;
        let label_r = (size as f32) * 0.315;
        let font_height = -((13.5 * scale).round() as i32);

        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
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
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let Ok(hbm) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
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

            let mask_slice = std::slice::from_raw_parts_mut(bits as *mut u8, s * s * 4);

            let span = 2.0 * PI / sectors.len().max(2) as f32;
            for (i, action) in sectors.iter().enumerate() {
                let label = action.label();
                // Zero mask buffer before each label so we can tint each sector independently
                mask_slice.fill(0);

                let angle = -PI * 0.5 + (i as f32) * span;
                let cx = (half + label_r * angle.cos()).round() as i32;
                let cy = (half + label_r * angle.sin()).round() as i32;
                let box_w = (48.0 * scale).round() as i32;
                let box_h = (24.0 * scale).round() as i32;
                let mut rc = RECT {
                    left: cx - box_w / 2,
                    top: cy - box_h / 2,
                    right: cx + box_w / 2,
                    bottom: cy + box_h / 2,
                };
                let mut wide: Vec<u16> = label.encode_utf16().collect();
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

                let y0 = (rc.top.max(0) as usize).min(s);
                let y1 = (rc.bottom.max(0) as usize).min(s);
                let x0 = (rc.left.max(0) as usize).min(s);
                let x1 = (rc.right.max(0) as usize).min(s);

                for y in y0..y1 {
                    for x in x0..x1 {
                        let idx = (y * s + x) * 4;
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

    fn update_layered_surface(hwnd: HWND, app: &AppHandle, size: u32, hover: i8, pos: Option<POINT>) {
        let dark = is_dark_theme(app);
        let sectors = current_sectors();
        let pixels = render_radial_premul_bgra(app, size, hover, dark, &sectors);

        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size as i32,
                    biHeight: -(size as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            if let Ok(hbm) = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                if !bits.is_null() {
                    std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
                    let old_bm = SelectObject(mem_dc, hbm.into());
                    let sz = SIZE {
                        cx: size as i32,
                        cy: size as i32,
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
                        commands::set_radial_hover_paused_inner(app, true);
                    }
                }
                let lx = (lparam.0 & 0xFFFF) as i16 as i32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let size = CURRENT_SIZE.load(Ordering::Relaxed);
                let next_hover = hit_test(lx, ly, size, current_sectors().len());
                let prev_hover = HOVER_STATE.swap(next_hover, Ordering::SeqCst);
                if prev_hover != next_hover {
                    if let Some(app) = APP_HANDLE.get() {
                        update_layered_surface(hwnd, app, size, next_hover, None);
                    }
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                TRACKING_LEAVE.store(false, Ordering::SeqCst);
                let prev = HOVER_STATE.swap(HOVER_NONE, Ordering::SeqCst);
                if let Some(app) = APP_HANDLE.get() {
                    if prev != HOVER_NONE {
                        let size = CURRENT_SIZE.load(Ordering::Relaxed);
                        update_layered_surface(hwnd, app, size, HOVER_NONE, None);
                    }
                    commands::set_radial_hover_paused_inner(app, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => LRESULT(0),
            WM_LBUTTONUP => {
                let lx = (lparam.0 & 0xFFFF) as i16 as i32;
                let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                let size = CURRENT_SIZE.load(Ordering::Relaxed);
                let sectors = current_sectors();
                let hit = hit_test(lx, ly, size, sectors.len());
                if let Some(app) = APP_HANDLE.get() {
                    commands::hide_radial_menu(app);
                    if hit >= 0 && (hit as usize) < sectors.len() {
                        let action = sectors[hit as usize];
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
                    commands::hide_radial_menu(app);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn ensure_window(app: &AppHandle) -> Option<HWND> {
        let _ = APP_HANDLE.set(app.clone());
        let existing = RADIAL_HWND.load(Ordering::SeqCst);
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
                220,
                220,
                None,
                None,
                None,
                None,
            )
            .ok()?
        };

        RADIAL_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
        Some(hwnd)
    }

    pub fn show_at_on_main_thread(
        app: &AppHandle,
        x: i32,
        y: i32,
    ) -> Option<(i32, i32, i32, i32)> {
        let hwnd = ensure_window(app)?;
        refresh_sectors(app);
        let dpi = monitor_dpi_for_point(x, y);
        let size = ((LOGICAL_SIZE * (dpi as f32) / 96.0).round() as u32).clamp(180, 440);
        CURRENT_SIZE.store(size, Ordering::SeqCst);
        HOVER_STATE.store(HOVER_NONE, Ordering::SeqCst);
        TRACKING_LEAVE.store(false, Ordering::SeqCst);

        let half = (size as i32) / 2;
        let mut px = x - half;
        let mut py = y - half;
        if let Some((left, top, right, bottom)) = capture::get_monitor_work_area_for_point(x, y) {
            px = px.clamp(left + 6, (right - size as i32 - 6).max(left + 6));
            py = py.clamp(top + 6, (bottom - size as i32 - 6).max(top + 6));
        }

        update_layered_surface(hwnd, app, size, HOVER_NONE, Some(POINT { x: px, y: py }));
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                px,
                py,
                size as i32,
                size as i32,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                return Some((r.left, r.top, r.right, r.bottom));
            }
        }
        Some((px, py, px + size as i32, py + size as i32))
    }

    pub fn hide_on_main_thread() {
        let raw = RADIAL_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            TRACKING_LEAVE.store(false, Ordering::SeqCst);
            HOVER_STATE.store(HOVER_NONE, Ordering::SeqCst);
            unsafe {
                let _ = ShowWindow(HWND(raw as *mut std::ffi::c_void), SW_HIDE);
            }
        }
    }

    pub fn destroy_on_main_thread() {
        let raw = RADIAL_HWND.swap(0, Ordering::SeqCst);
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
