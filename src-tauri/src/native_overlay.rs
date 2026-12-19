//! Pure native Win32 fullscreen screenshot overlay with PixPin-inspired UX:
//! - Zero WebView2 overhead (~15-35 ms open latency, ~0 MB idle RAM)
//! - Z-ordered DWM window auto-snapping (hover to highlight, click to select, drag to crop)
//! - Cursor pixel magnifier with crosshair, dimensions, and RGB/HEX readout
//! - Post-selection 8-handle resize, drag-to-move, 1px arrow-key nudge, double-click/Enter confirm
//! - Floating action toolbar (Translate / Copy OCR Text / Copy Image / Save PNG / Cancel)
//! - Coexists with Instant OCR mode (release mouse to OCR immediately)

#[cfg(not(target_os = "windows"))]
use tauri::AppHandle;

#[cfg(not(target_os = "windows"))]
use crate::capture::CapturedScreen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayAction {
    Translate,
    CopyText,
    CopyImage,
    SaveImage,
}

#[derive(Debug, Clone, Copy)]
pub struct OverlayOptions {
    pub instant_ocr: bool,
    pub copy_only: bool,
}

#[cfg(target_os = "windows")]
mod win_impl {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::OnceLock;
    use tauri::AppHandle;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen,
        CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetDC,
        InvalidateRect, LineTo, MoveToEx, ReleaseDC, RoundRect, SelectObject, SetBkMode,
        SetStretchBltMode, SetTextColor, StretchBlt, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        CLIP_DEFAULT_PRECIS, COLORONCOLOR, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
        DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, FF_SWISS, HBITMAP, HBRUSH, HDC, HFONT,
        HPEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, CLEARTYPE_QUALITY, SRCCOPY,
        TRANSPARENT,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_DOWN,
        VK_ESCAPE, VK_LEFT, VK_MENU, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, LoadCursorW, RegisterClassW,
        SetCursor, SetForegroundWindow, SetWindowPos, ShowWindow, CS_DBLCLKS, CS_HREDRAW,
        CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_SIZEALL, IDC_SIZENESW,
        IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WM_CAPTURECHANGED,
        WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETCURSOR, WNDCLASSW, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_POPUP,
    };

    use super::{OverlayAction, OverlayOptions};
    use crate::capture::{CaptureRect, CapturedScreen, OcrRegion};
    use crate::commands;

    static APP_HANDLE: OnceLock<AppHandle> = OnceLock::new();
    static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
    static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static OVERLAY_ACTIVE: AtomicBool = AtomicBool::new(false);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ResizeHandle {
        Nw,
        N,
        Ne,
        E,
        Se,
        S,
        Sw,
        W,
        Move,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ToolbarCmd {
        Translate,
        CopyText,
        CopyImage,
        SaveImage,
        Cancel,
    }

    #[derive(Debug, Clone, Copy)]
    struct ToolbarButton {
        cmd: ToolbarCmd,
        rect: CaptureRect,
        label: &'static str,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Phase {
        Idle,
        Dragging {
            anchor_x: i32,
            anchor_y: i32,
            moved: bool,
        },
        Selected,
        Adjusting {
            handle: ResizeHandle,
            start_x: i32,
            start_y: i32,
            orig: CaptureRect,
        },
    }

    struct GdiBuffers {
        width: i32,
        height: i32,
        bright_dc: HDC,
        bright_bmp: HBITMAP,
        dim_dc: HDC,
        dim_bmp: HBITMAP,
        back_dc: HDC,
        back_bmp: HBITMAP,
    }

    impl Drop for GdiBuffers {
        fn drop(&mut self) {
            unsafe {
                if !self.bright_dc.is_invalid() {
                    let _ = DeleteDC(self.bright_dc);
                }
                if !self.bright_bmp.is_invalid() {
                    let _ = DeleteObject(self.bright_bmp.into());
                }
                if !self.dim_dc.is_invalid() {
                    let _ = DeleteDC(self.dim_dc);
                }
                if !self.dim_bmp.is_invalid() {
                    let _ = DeleteObject(self.dim_bmp.into());
                }
                if !self.back_dc.is_invalid() {
                    let _ = DeleteDC(self.back_dc);
                }
                if !self.back_bmp.is_invalid() {
                    let _ = DeleteObject(self.back_bmp.into());
                }
            }
        }
    }

    struct OverlaySession {
        captured: CapturedScreen,
        buffers: GdiBuffers,
        options: OverlayOptions,
        phase: Phase,
        cursor_x: i32,
        cursor_y: i32,
        hover_window: Option<CaptureRect>,
        selection: Option<CaptureRect>,
        toolbar_buttons: Vec<ToolbarButton>,
        toolbar_rect: Option<CaptureRect>,
        hovered_btn: Option<ToolbarCmd>,
    }

    thread_local! {
        static SESSION: RefCell<Option<OverlaySession>> = const { RefCell::new(None) };
    }

    fn class_name_wide() -> Vec<u16> {
        "SnapTransNativeOverlay\0".encode_utf16().collect()
    }

    fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
        COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
    }

    fn scale_px(base: i32, dpi: u32) -> i32 {
        ((base * dpi as i32) + 48) / 96
    }

    fn create_top_down_dib(
        screen_dc: HDC,
        width: i32,
        height: i32,
    ) -> Result<(HDC, HBITMAP, *mut u8), String> {
        unsafe {
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                return Err("CreateCompatibleDC 失败".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection 失败: {e}"))?;
            if dib.is_invalid() || bits.is_null() {
                if !dib.is_invalid() {
                    let _ = DeleteObject(dib.into());
                }
                let _ = DeleteDC(mem_dc);
                return Err("CreateDIBSection 返回无效句柄".into());
            }
            SelectObject(mem_dc, dib.into());
            Ok((mem_dc, dib, bits as *mut u8))
        }
    }

    fn build_gdi_buffers(captured: &CapturedScreen) -> Result<GdiBuffers, String> {
        let width = captured.bounds.width as i32;
        let height = captured.bounds.height as i32;
        let byte_len = (width as usize) * (height as usize) * 4;
        if captured.pixels.len() < byte_len {
            return Err("截屏像素缓冲大小不匹配".into());
        }

        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err("GetDC 失败".into());
            }

            let bright = create_top_down_dib(screen_dc, width, height);
            let dim = create_top_down_dib(screen_dc, width, height);
            let back = create_top_down_dib(screen_dc, width, height);
            ReleaseDC(None, screen_dc);

            let (bright_dc, bright_bmp, bright_ptr) = bright?;
            let (dim_dc, dim_bmp, dim_ptr) = match dim {
                Ok(v) => v,
                Err(e) => {
                    let _ = DeleteDC(bright_dc);
                    let _ = DeleteObject(bright_bmp.into());
                    return Err(e);
                }
            };
            let (back_dc, back_bmp, _) = match back {
                Ok(v) => v,
                Err(e) => {
                    let _ = DeleteDC(bright_dc);
                    let _ = DeleteObject(bright_bmp.into());
                    let _ = DeleteDC(dim_dc);
                    let _ = DeleteObject(dim_bmp.into());
                    return Err(e);
                }
            };

            let src = &captured.pixels[..byte_len];
            std::ptr::copy_nonoverlapping(src.as_ptr(), bright_ptr, byte_len);

            // Pre-darken full virtual screen (~48% brightness) once so every paint frame is a fast BitBlt
            let dim_slice = std::slice::from_raw_parts_mut(dim_ptr, byte_len);
            for (d, s) in dim_slice.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                d[0] = ((s[0] as u32 * 128) >> 8) as u8;
                d[1] = ((s[1] as u32 * 128) >> 8) as u8;
                d[2] = ((s[2] as u32 * 128) >> 8) as u8;
                d[3] = 255;
            }

            Ok(GdiBuffers {
                width,
                height,
                bright_dc,
                bright_bmp,
                dim_dc,
                dim_bmp,
                back_dc,
                back_bmp,
            })
        }
    }

    fn normalize_rect(x0: i32, y0: i32, x1: i32, y1: i32, max_w: i32, max_h: i32) -> CaptureRect {
        let left = x0.min(x1).clamp(0, max_w);
        let top = y0.min(y1).clamp(0, max_h);
        let right = x0.max(x1).clamp(0, max_w);
        let bottom = y0.max(y1).clamp(0, max_h);
        CaptureRect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn is_shift_down() -> bool {
        unsafe { (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
    }

    fn is_alt_down() -> bool {
        unsafe { (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 }
    }

    fn is_ctrl_down() -> bool {
        unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 }
    }

    impl OverlaySession {
        fn max_w(&self) -> i32 {
            self.captured.bounds.width as i32
        }

        fn max_h(&self) -> i32 {
            self.captured.bounds.height as i32
        }

        fn active_rect(&self) -> Option<CaptureRect> {
            match self.phase {
                Phase::Idle => self.hover_window,
                Phase::Dragging { .. } | Phase::Selected | Phase::Adjusting { .. } => {
                    self.selection
                }
            }
        }

        fn update_hover_window(&mut self) {
            if is_alt_down() {
                self.hover_window = None;
                return;
            }
            for &w in &self.captured.windows {
                if w.contains(self.cursor_x, self.cursor_y) {
                    self.hover_window = Some(w);
                    return;
                }
            }
            // Fallback to snapping the monitor under cursor when hovering empty desktop
            let mon = self.captured.monitor_at(self.cursor_x, self.cursor_y);
            self.hover_window = Some(mon.rect);
        }

        fn rebuild_toolbar(&mut self) {
            self.toolbar_buttons.clear();
            self.toolbar_rect = None;

            if self.phase != Phase::Selected {
                return;
            }
            let Some(sel) = self.selection else {
                return;
            };

            let cx = (sel.left + sel.right) / 2;
            let cy = (sel.top + sel.bottom) / 2;
            let mon = self.captured.monitor_at(cx, cy);
            let dpi = mon.dpi;

            let pad_x = scale_px(6, dpi);
            let pad_y = scale_px(5, dpi);
            let gap = scale_px(4, dpi);
            let btn_h = scale_px(28, dpi);
            let bar_h = btn_h + pad_y * 2;
            let margin = scale_px(8, dpi);

            let items: &[(ToolbarCmd, &str, i32)] = &[
                (ToolbarCmd::Translate, "翻译", scale_px(58, dpi)),
                (ToolbarCmd::CopyText, "提字", scale_px(52, dpi)),
                (ToolbarCmd::CopyImage, "复制图", scale_px(62, dpi)),
                (ToolbarCmd::SaveImage, "保存", scale_px(52, dpi)),
                (ToolbarCmd::Cancel, "取消", scale_px(52, dpi)),
            ];

            let total_btn_w: i32 = items.iter().map(|(_, _, w)| *w).sum();
            let bar_w = total_btn_w + pad_x * 2 + gap * (items.len() as i32 - 1);

            // Prefer right-aligned below selection (PixPin style); flip above or inside if clamped
            let mut bar_x = sel.right - bar_w;
            if bar_x < mon.rect.left + margin {
                bar_x = sel.left;
            }
            bar_x = bar_x.clamp(
                mon.rect.left + margin,
                (mon.rect.right - bar_w - margin).max(mon.rect.left + margin),
            );

            let bar_y = if sel.bottom + margin + bar_h <= mon.rect.bottom - margin {
                sel.bottom + margin
            } else if sel.top - margin - bar_h >= mon.rect.top + margin {
                sel.top - margin - bar_h
            } else {
                (sel.bottom - bar_h - margin).clamp(
                    mon.rect.top + margin,
                    (mon.rect.bottom - bar_h - margin).max(mon.rect.top + margin),
                )
            };

            self.toolbar_rect = Some(CaptureRect {
                left: bar_x,
                top: bar_y,
                right: bar_x + bar_w,
                bottom: bar_y + bar_h,
            });

            let mut cur_x = bar_x + pad_x;
            for &(cmd, label, w) in items {
                self.toolbar_buttons.push(ToolbarButton {
                    cmd,
                    rect: CaptureRect {
                        left: cur_x,
                        top: bar_y + pad_y,
                        right: cur_x + w,
                        bottom: bar_y + pad_y + btn_h,
                    },
                    label,
                });
                cur_x += w + gap;
            }
        }

        fn hit_toolbar(&self, x: i32, y: i32) -> Option<ToolbarCmd> {
            for btn in &self.toolbar_buttons {
                if btn.rect.contains(x, y) {
                    return Some(btn.cmd);
                }
            }
            None
        }

        fn hit_selection_handle(&self, x: i32, y: i32) -> Option<ResizeHandle> {
            let sel = self.selection?;
            let mon = self.captured.monitor_at(x, y);
            let r = scale_px(7, mon.dpi);
            let mx = (sel.left + sel.right) / 2;
            let my = (sel.top + sel.bottom) / 2;

            let near = |px: i32, py: i32| (x - px).abs() <= r && (y - py).abs() <= r;

            if near(sel.left, sel.top) {
                return Some(ResizeHandle::Nw);
            }
            if near(sel.right, sel.top) {
                return Some(ResizeHandle::Ne);
            }
            if near(sel.right, sel.bottom) {
                return Some(ResizeHandle::Se);
            }
            if near(sel.left, sel.bottom) {
                return Some(ResizeHandle::Sw);
            }
            if near(mx, sel.top) {
                return Some(ResizeHandle::N);
            }
            if near(mx, sel.bottom) {
                return Some(ResizeHandle::S);
            }
            if near(sel.left, my) {
                return Some(ResizeHandle::W);
            }
            if near(sel.right, my) {
                return Some(ResizeHandle::E);
            }

            // Edge strips for easy grabbing
            let edge = scale_px(5, mon.dpi);
            if (x - sel.left).abs() <= edge && y >= sel.top && y <= sel.bottom {
                return Some(ResizeHandle::W);
            }
            if (x - sel.right).abs() <= edge && y >= sel.top && y <= sel.bottom {
                return Some(ResizeHandle::E);
            }
            if (y - sel.top).abs() <= edge && x >= sel.left && x <= sel.right {
                return Some(ResizeHandle::N);
            }
            if (y - sel.bottom).abs() <= edge && x >= sel.left && x <= sel.right {
                return Some(ResizeHandle::S);
            }

            if sel.contains(x, y) {
                return Some(ResizeHandle::Move);
            }
            None
        }

        fn default_action(&self) -> OverlayAction {
            if self.options.copy_only {
                OverlayAction::CopyText
            } else {
                OverlayAction::Translate
            }
        }
    }

    fn make_ui_font(height_px: i32, bold: bool) -> HFONT {
        let mut face = [0u16; 32];
        for (i, ch) in "Microsoft YaHei UI".encode_utf16().enumerate().take(31) {
            face[i] = ch;
        }
        unsafe {
            CreateFontW(
                -height_px,
                0,
                0,
                0,
                if bold { 600 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                PCWSTR(face.as_ptr()),
            )
        }
    }

    fn draw_rounded_box(
        dc: HDC,
        r: CaptureRect,
        radius: i32,
        fill_color: COLORREF,
        border_color: COLORREF,
        border_width: i32,
    ) {
        unsafe {
            let brush: HBRUSH = CreateSolidBrush(fill_color);
            let pen: HPEN = CreatePen(PS_SOLID, border_width, border_color);
            let old_b = SelectObject(dc, brush.into());
            let old_p = SelectObject(dc, pen.into());
            let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, radius, radius);
            SelectObject(dc, old_b);
            SelectObject(dc, old_p);
            let _ = DeleteObject(brush.into());
            let _ = DeleteObject(pen.into());
        }
    }

    fn draw_text_in_rect(
        dc: HDC,
        text: &str,
        r: CaptureRect,
        font: HFONT,
        color: COLORREF,
        centered: bool,
    ) {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut wr = RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        unsafe {
            let old_f = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, color);
            let flags = if centered {
                DT_CENTER | DT_VCENTER | DT_SINGLELINE
            } else {
                DT_LEFT | DT_VCENTER | DT_SINGLELINE
            };
            DrawTextW(dc, &mut wide, &mut wr, flags);
            SelectObject(dc, old_f);
        }
    }

    fn draw_selection_frame(dc: HDC, sel: CaptureRect, dpi: u32, accent: COLORREF, show_handles: bool) {
        let border_w = scale_px(2, dpi).max(1);
        unsafe {
            // Draw crisp 2px border around selection
            let brush = CreateSolidBrush(accent);
            let top = RECT {
                left: sel.left,
                top: sel.top,
                right: sel.right,
                bottom: (sel.top + border_w).min(sel.bottom),
            };
            let bottom = RECT {
                left: sel.left,
                top: (sel.bottom - border_w).max(sel.top),
                right: sel.right,
                bottom: sel.bottom,
            };
            let left = RECT {
                left: sel.left,
                top: sel.top,
                right: (sel.left + border_w).min(sel.right),
                bottom: sel.bottom,
            };
            let right = RECT {
                left: (sel.right - border_w).max(sel.left),
                top: sel.top,
                right: sel.right,
                bottom: sel.bottom,
            };
            let _ = FillRect(dc, &top, brush);
            let _ = FillRect(dc, &bottom, brush);
            let _ = FillRect(dc, &left, brush);
            let _ = FillRect(dc, &right, brush);
            let _ = DeleteObject(brush.into());
        }

        if !show_handles {
            return;
        }

        let hs = scale_px(4, dpi).max(3);
        let mx = (sel.left + sel.right) / 2;
        let my = (sel.top + sel.bottom) / 2;
        let points = [
            (sel.left, sel.top),
            (mx, sel.top),
            (sel.right, sel.top),
            (sel.right, my),
            (sel.right, sel.bottom),
            (mx, sel.bottom),
            (sel.left, sel.bottom),
            (sel.left, my),
        ];

        for (px, py) in points {
            let hr = CaptureRect {
                left: px - hs,
                top: py - hs,
                right: px + hs + 1,
                bottom: py + hs + 1,
            };
            draw_rounded_box(dc, hr, 3, rgb(255, 255, 255), accent, scale_px(1, dpi).max(1));
        }
    }

    fn draw_size_pill(dc: HDC, s: &OverlaySession, sel: CaptureRect) {
        let mon = s.captured.monitor_at(sel.left, sel.top);
        let dpi = mon.dpi;
        let mode_str = if s.options.copy_only {
            "仅提字"
        } else {
            "识别翻译"
        };
        let label = format!("{} × {} · {}", sel.width(), sel.height(), mode_str);

        let pill_h = scale_px(22, dpi);
        let pill_w = scale_px(148, dpi);
        let gap = scale_px(6, dpi);

        let x = sel
            .left
            .clamp(mon.rect.left + gap, (mon.rect.right - pill_w - gap).max(mon.rect.left));
        let y = if sel.top - pill_h - gap >= mon.rect.top + gap {
            sel.top - pill_h - gap
        } else {
            (sel.top + gap).min(mon.rect.bottom - pill_h - gap)
        };

        let pill = CaptureRect {
            left: x,
            top: y,
            right: x + pill_w,
            bottom: y + pill_h,
        };
        let accent = if s.options.copy_only {
            rgb(20, 184, 166)
        } else {
            rgb(14, 165, 233)
        };
        draw_rounded_box(dc, pill, scale_px(6, dpi), rgb(15, 23, 42), accent, 1);
        let font = make_ui_font(scale_px(12, dpi), false);
        draw_text_in_rect(dc, &label, pill, font, rgb(248, 250, 252), true);
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }

    fn draw_top_hint_bar(dc: HDC, s: &OverlaySession) {
        let mon = s.captured.monitor_at(s.cursor_x, s.cursor_y);
        let dpi = mon.dpi;
        let bar_w = scale_px(430, dpi);
        let bar_h = scale_px(30, dpi);
        let x = (mon.rect.left + mon.rect.right - bar_w) / 2;
        let y = mon.rect.top + scale_px(14, dpi);

        let bar = CaptureRect {
            left: x,
            top: y,
            right: x + bar_w,
            bottom: y + bar_h,
        };

        let mode_badge = if s.options.copy_only {
            "仅提字"
        } else {
            "识别翻译"
        };
        let flow_badge = if s.options.instant_ocr {
            "极速"
        } else {
            "微调"
        };
        let hint = format!(
            "[{mode_badge} · {flow_badge}] 单击选窗 / 拖拽框选 · Tab 切换 · 右键退出"
        );

        let border = if s.options.copy_only {
            rgb(20, 184, 166)
        } else {
            rgb(56, 189, 248)
        };
        draw_rounded_box(dc, bar, scale_px(14, dpi), rgb(15, 23, 42), border, 1);
        let font = make_ui_font(scale_px(12, dpi), false);
        draw_text_in_rect(dc, &hint, bar, font, rgb(226, 232, 240), true);
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }

    fn draw_magnifier(dc: HDC, s: &OverlaySession) {
        let mon = s.captured.monitor_at(s.cursor_x, s.cursor_y);
        let dpi = mon.dpi;

        // Sample 21x15 pixels around cursor, zoom 6x (scaled by DPI)
        let src_w = 21;
        let src_h = 15;
        let zoom = scale_px(6, dpi).max(5);
        let view_w = src_w * zoom;
        let view_h = src_h * zoom;
        let info_h = scale_px(38, dpi);
        let total_w = view_w + 2;
        let total_h = view_h + info_h + 2;
        let offset = scale_px(18, dpi);

        let mut mx = s.cursor_x + offset;
        let mut my = s.cursor_y + offset;
        if mx + total_w > mon.rect.right - 8 {
            mx = s.cursor_x - total_w - offset;
        }
        if my + total_h > mon.rect.bottom - 8 {
            my = s.cursor_y - total_h - offset;
        }
        mx = mx.clamp(mon.rect.left + 4, (mon.rect.right - total_w - 4).max(mon.rect.left + 4));
        my = my.clamp(mon.rect.top + 4, (mon.rect.bottom - total_h - 4).max(mon.rect.top + 4));

        let frame = CaptureRect {
            left: mx,
            top: my,
            right: mx + total_w,
            bottom: my + total_h,
        };
        draw_rounded_box(dc, frame, 4, rgb(15, 23, 42), rgb(71, 85, 105), 1);

        let src_x = (s.cursor_x - src_w / 2).clamp(0, (s.max_w() - src_w).max(0));
        let src_y = (s.cursor_y - src_h / 2).clamp(0, (s.max_h() - src_h).max(0));

        unsafe {
            SetStretchBltMode(dc, COLORONCOLOR);
            let _ = StretchBlt(
                dc,
                mx + 1,
                my + 1,
                view_w,
                view_h,
                Some(s.buffers.bright_dc),
                src_x,
                src_y,
                src_w,
                src_h,
                SRCCOPY,
            );

            // Center crosshair highlighting exact cursor pixel
            let cx = mx + 1 + (s.cursor_x - src_x) * zoom + zoom / 2;
            let cy = my + 1 + (s.cursor_y - src_y) * zoom + zoom / 2;
            let cross_pen = CreatePen(PS_SOLID, 1, rgb(56, 189, 248));
            let old_p = SelectObject(dc, cross_pen.into());
            let _ = MoveToEx(dc, mx + 1, cy, None);
            let _ = LineTo(dc, mx + 1 + view_w, cy);
            let _ = MoveToEx(dc, cx, my + 1, None);
            let _ = LineTo(dc, cx, my + 1 + view_h);
            SelectObject(dc, old_p);
            let _ = DeleteObject(cross_pen.into());
        }

        // Sample RGB color under cursor
        let px_x = s.cursor_x.clamp(0, s.max_w().saturating_sub(1)) as usize;
        let px_y = s.cursor_y.clamp(0, s.max_h().saturating_sub(1)) as usize;
        let idx = (px_y * (s.max_w() as usize) + px_x) * 4;
        let (r, g, b) = if idx + 3 < s.captured.pixels.len() {
            (
                s.captured.pixels[idx + 2],
                s.captured.pixels[idx + 1],
                s.captured.pixels[idx],
            )
        } else {
            (0, 0, 0)
        };

        let line1 = if let Some(sel) = s.selection {
            format!("{} × {}", sel.width(), sel.height())
        } else {
            format!("({}, {})", s.cursor_x, s.cursor_y)
        };
        let line2 = format!("#{:02X}{:02X}{:02X}", r, g, b);

        let font = make_ui_font(scale_px(11, dpi), false);
        let r1 = CaptureRect {
            left: mx + 6,
            top: my + 1 + view_h + 2,
            right: mx + total_w - 6,
            bottom: my + 1 + view_h + info_h / 2 + 1,
        };
        let r2 = CaptureRect {
            left: mx + 6,
            top: my + 1 + view_h + info_h / 2,
            right: mx + total_w - 6,
            bottom: my + total_h - 2,
        };
        draw_text_in_rect(dc, &line1, r1, font, rgb(248, 250, 252), true);
        draw_text_in_rect(dc, &line2, r2, font, rgb(148, 163, 184), true);
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }

    fn draw_toolbar(dc: HDC, s: &OverlaySession) {
        let Some(bar) = s.toolbar_rect else {
            return;
        };
        let mon = s.captured.monitor_at(bar.left, bar.top);
        let dpi = mon.dpi;

        draw_rounded_box(dc, bar, scale_px(10, dpi), rgb(15, 23, 42), rgb(51, 65, 85), 1);

        let font = make_ui_font(scale_px(12, dpi), true);
        for btn in &s.toolbar_buttons {
            let hovered = s.hovered_btn == Some(btn.cmd);
            let is_primary_translate = btn.cmd == ToolbarCmd::Translate && !s.options.copy_only;
            let is_primary_copy = btn.cmd == ToolbarCmd::CopyText && s.options.copy_only;

            let (fill, text_col) = if is_primary_translate {
                (
                    if hovered { rgb(2, 132, 199) } else { rgb(14, 165, 233) },
                    rgb(255, 255, 255),
                )
            } else if is_primary_copy {
                (
                    if hovered { rgb(13, 148, 136) } else { rgb(20, 184, 166) },
                    rgb(255, 255, 255),
                )
            } else if btn.cmd == ToolbarCmd::Cancel && hovered {
                (rgb(225, 29, 72), rgb(255, 255, 255))
            } else if hovered {
                (rgb(51, 65, 85), rgb(255, 255, 255))
            } else {
                (rgb(30, 41, 59), rgb(226, 232, 240))
            };

            draw_rounded_box(dc, btn.rect, scale_px(6, dpi), fill, fill, 1);
            draw_text_in_rect(dc, btn.label, btn.rect, font, text_col, true);
        }
        unsafe {
            let _ = DeleteObject(font.into());
        }
    }

    fn paint_session(hwnd: HWND, s: &OverlaySession) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc.is_invalid() {
                return;
            }

            let back = s.buffers.back_dc;
            let w = s.buffers.width;
            let h = s.buffers.height;

            // 1. Darkened background
            let _ = BitBlt(back, 0, 0, w, h, Some(s.buffers.dim_dc), 0, 0, SRCCOPY);

            // 2. Bright highlight cutout for active selection or hovered window
            if let Some(sel) = s.active_rect() {
                let sw = sel.width();
                let sh = sel.height();
                if sw > 0 && sh > 0 {
                    let _ = BitBlt(
                        back,
                        sel.left,
                        sel.top,
                        sw,
                        sh,
                        Some(s.buffers.bright_dc),
                        sel.left,
                        sel.top,
                        SRCCOPY,
                    );

                    let mon = s.captured.monitor_at(sel.left, sel.top);
                    let accent = if s.options.copy_only {
                        rgb(20, 184, 166)
                    } else {
                        rgb(56, 189, 248)
                    };
                    let show_handles = matches!(s.phase, Phase::Selected | Phase::Adjusting { .. });
                    draw_selection_frame(back, sel, mon.dpi, accent, show_handles);
                    draw_size_pill(back, s, sel);
                }
            }

            // 3. Top hint pill when idle
            if s.phase == Phase::Idle {
                draw_top_hint_bar(back, s);
            }

            // 4. Cursor pixel magnifier while locating / dragging / resizing
            let show_magnifier = match s.phase {
                Phase::Idle | Phase::Dragging { .. } => true,
                Phase::Adjusting { handle, .. } => handle != ResizeHandle::Move,
                Phase::Selected => false,
            };
            if show_magnifier {
                draw_magnifier(back, s);
            }

            // 5. Floating action toolbar when selection is ready
            if s.phase == Phase::Selected {
                draw_toolbar(back, s);
            }

            // Present backbuffer to window in a single flicker-free BitBlt
            let _ = BitBlt(hdc, 0, 0, w, h, Some(back), 0, 0, SRCCOPY);
            let _ = EndPaint(hwnd, &ps);
        }
    }

    fn request_repaint(hwnd: HWND) {
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }

    fn finish_and_close(hwnd: HWND, action: Option<OverlayAction>) {
        let taken = SESSION.with(|cell| cell.borrow_mut().take());
        OVERLAY_ACTIVE.store(false, Ordering::SeqCst);

        unsafe {
            let _ = ReleaseCapture();
            let _ = ShowWindow(hwnd, SW_HIDE);
        }

        let Some(session) = taken else {
            return;
        };

        let Some(act) = action else {
            if let Some(app) = APP_HANDLE.get() {
                commands::notify_native_overlay_closed(app);
            }
            return;
        };

        let Some(sel) = session.selection else {
            if let Some(app) = APP_HANDLE.get() {
                commands::notify_native_overlay_closed(app);
            }
            return;
        };

        if sel.width() < 4 || sel.height() < 4 {
            if let Some(app) = APP_HANDLE.get() {
                commands::notify_native_overlay_closed(app);
            }
            return;
        }

        let region = OcrRegion {
            x: sel.left,
            y: sel.top,
            width: sel.width() as u32,
            height: sel.height() as u32,
        };
        let captured = session.captured;
        // Drop GDI buffers immediately before spawning async work
        drop(session.buffers);

        if let Some(app) = APP_HANDLE.get() {
            commands::dispatch_native_overlay_action(app.clone(), captured, region, act);
        }
    }

    fn update_cursor_icon(s: &OverlaySession) {
        let cursor_id = match s.phase {
            Phase::Selected => {
                if s.hit_toolbar(s.cursor_x, s.cursor_y).is_some() {
                    IDC_HAND
                } else {
                    match s.hit_selection_handle(s.cursor_x, s.cursor_y) {
                        Some(ResizeHandle::Nw | ResizeHandle::Se) => IDC_SIZENWSE,
                        Some(ResizeHandle::Ne | ResizeHandle::Sw) => IDC_SIZENESW,
                        Some(ResizeHandle::N | ResizeHandle::S) => IDC_SIZENS,
                        Some(ResizeHandle::W | ResizeHandle::E) => IDC_SIZEWE,
                        Some(ResizeHandle::Move) => IDC_SIZEALL,
                        None => IDC_CROSS,
                    }
                }
            }
            Phase::Adjusting { handle, .. } => match handle {
                ResizeHandle::Nw | ResizeHandle::Se => IDC_SIZENWSE,
                ResizeHandle::Ne | ResizeHandle::Sw => IDC_SIZENESW,
                ResizeHandle::N | ResizeHandle::S => IDC_SIZENS,
                ResizeHandle::W | ResizeHandle::E => IDC_SIZEWE,
                ResizeHandle::Move => IDC_SIZEALL,
            },
            Phase::Idle | Phase::Dragging { .. } => IDC_CROSS,
        };
        unsafe {
            if let Ok(cur) = LoadCursorW(None, cursor_id) {
                SetCursor(Some(cur));
            } else if let Ok(cur) = LoadCursorW(None, IDC_ARROW) {
                SetCursor(Some(cur));
            }
        }
    }

    fn unpack_point(lparam: LPARAM) -> (i32, i32) {
        let x = (lparam.0 & 0xFFFF) as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        (x, y)
    }

    fn apply_adjust(
        handle: ResizeHandle,
        orig: CaptureRect,
        dx: i32,
        dy: i32,
        max_w: i32,
        max_h: i32,
    ) -> CaptureRect {
        match handle {
            ResizeHandle::Move => {
                let w = orig.width();
                let h = orig.height();
                let left = (orig.left + dx).clamp(0, (max_w - w).max(0));
                let top = (orig.top + dy).clamp(0, (max_h - h).max(0));
                CaptureRect {
                    left,
                    top,
                    right: left + w,
                    bottom: top + h,
                }
            }
            ResizeHandle::Nw => {
                normalize_rect(orig.left + dx, orig.top + dy, orig.right, orig.bottom, max_w, max_h)
            }
            ResizeHandle::N => {
                normalize_rect(orig.left, orig.top + dy, orig.right, orig.bottom, max_w, max_h)
            }
            ResizeHandle::Ne => {
                normalize_rect(orig.left, orig.top + dy, orig.right + dx, orig.bottom, max_w, max_h)
            }
            ResizeHandle::E => {
                normalize_rect(orig.left, orig.top, orig.right + dx, orig.bottom, max_w, max_h)
            }
            ResizeHandle::Se => {
                normalize_rect(orig.left, orig.top, orig.right + dx, orig.bottom + dy, max_w, max_h)
            }
            ResizeHandle::S => {
                normalize_rect(orig.left, orig.top, orig.right, orig.bottom + dy, max_w, max_h)
            }
            ResizeHandle::Sw => {
                normalize_rect(orig.left + dx, orig.top, orig.right, orig.bottom + dy, max_w, max_h)
            }
            ResizeHandle::W => {
                normalize_rect(orig.left + dx, orig.top, orig.right, orig.bottom, max_w, max_h)
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_ERASEBKGND => LRESULT(1),

            WM_PAINT => {
                SESSION.with(|cell| {
                    if let Some(ref s) = *cell.borrow() {
                        paint_session(hwnd, s);
                    } else {
                        let mut ps = PAINTSTRUCT::default();
                        let _ = BeginPaint(hwnd, &mut ps);
                        let _ = EndPaint(hwnd, &ps);
                    }
                });
                LRESULT(0)
            }

            WM_SETCURSOR => {
                let handled = SESSION.with(|cell| {
                    if let Some(ref s) = *cell.borrow() {
                        update_cursor_icon(s);
                        true
                    } else {
                        false
                    }
                });
                if handled {
                    LRESULT(1)
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }

            WM_MOUSEMOVE => {
                let (x, y) = unpack_point(lparam);
                let mut need_paint = false;
                SESSION.with(|cell| {
                    if let Some(ref mut s) = *cell.borrow_mut() {
                        s.cursor_x = x;
                        s.cursor_y = y;
                        match s.phase {
                            Phase::Idle => {
                                s.update_hover_window();
                                need_paint = true;
                            }
                            Phase::Dragging {
                                anchor_x,
                                anchor_y,
                                moved,
                            } => {
                                let dist = (x - anchor_x).abs().max((y - anchor_y).abs());
                                let now_moved = moved || dist >= 5;
                                if now_moved {
                                    let (tx, ty) = if is_shift_down() {
                                        let dx = x - anchor_x;
                                        let dy = y - anchor_y;
                                        let side = dx.abs().max(dy.abs());
                                        (
                                            anchor_x + if dx >= 0 { side } else { -side },
                                            anchor_y + if dy >= 0 { side } else { -side },
                                        )
                                    } else {
                                        (x, y)
                                    };
                                    s.phase = Phase::Dragging {
                                        anchor_x,
                                        anchor_y,
                                        moved: true,
                                    };
                                    s.selection = Some(normalize_rect(
                                        anchor_x,
                                        anchor_y,
                                        tx,
                                        ty,
                                        s.max_w(),
                                        s.max_h(),
                                    ));
                                    need_paint = true;
                                }
                            }
                            Phase::Selected => {
                                let next_hover = s.hit_toolbar(x, y);
                                if next_hover != s.hovered_btn {
                                    s.hovered_btn = next_hover;
                                    need_paint = true;
                                }
                                update_cursor_icon(s);
                            }
                            Phase::Adjusting {
                                handle,
                                start_x,
                                start_y,
                                orig,
                            } => {
                                s.selection = Some(apply_adjust(
                                    handle,
                                    orig,
                                    x - start_x,
                                    y - start_y,
                                    s.max_w(),
                                    s.max_h(),
                                ));
                                need_paint = true;
                            }
                        }
                    }
                });
                if need_paint {
                    request_repaint(hwnd);
                }
                LRESULT(0)
            }

            WM_LBUTTONDOWN => {
                let (x, y) = unpack_point(lparam);
                let mut action_to_run: Option<Option<OverlayAction>> = None;
                let mut need_paint = false;

                SESSION.with(|cell| {
                    if let Some(ref mut s) = *cell.borrow_mut() {
                        s.cursor_x = x;
                        s.cursor_y = y;

                        if s.phase == Phase::Selected {
                            if let Some(cmd) = s.hit_toolbar(x, y) {
                                action_to_run = Some(match cmd {
                                    ToolbarCmd::Translate => Some(OverlayAction::Translate),
                                    ToolbarCmd::CopyText => Some(OverlayAction::CopyText),
                                    ToolbarCmd::CopyImage => Some(OverlayAction::CopyImage),
                                    ToolbarCmd::SaveImage => Some(OverlayAction::SaveImage),
                                    ToolbarCmd::Cancel => None,
                                });
                                return;
                            }

                            if let Some(handle) = s.hit_selection_handle(x, y) {
                                if let Some(orig) = s.selection {
                                    s.phase = Phase::Adjusting {
                                        handle,
                                        start_x: x,
                                        start_y: y,
                                        orig,
                                    };
                                    s.toolbar_buttons.clear();
                                    s.toolbar_rect = None;
                                    s.hovered_btn = None;
                                    SetCapture(hwnd);
                                    need_paint = true;
                                    return;
                                }
                            }
                        }

                        // Start new drag (either from Idle or clicking outside existing selection)
                        s.phase = Phase::Dragging {
                            anchor_x: x,
                            anchor_y: y,
                            moved: false,
                        };
                        s.selection = None;
                        s.toolbar_buttons.clear();
                        s.toolbar_rect = None;
                        s.hovered_btn = None;
                        SetCapture(hwnd);
                        need_paint = true;
                    }
                });

                if let Some(act) = action_to_run {
                    finish_and_close(hwnd, act);
                } else if need_paint {
                    request_repaint(hwnd);
                }
                LRESULT(0)
            }

            WM_LBUTTONUP => {
                let (x, y) = unpack_point(lparam);
                let mut instant_action: Option<OverlayAction> = None;
                let mut need_paint = false;

                let _ = ReleaseCapture();

                SESSION.with(|cell| {
                    if let Some(ref mut s) = *cell.borrow_mut() {
                        s.cursor_x = x;
                        s.cursor_y = y;

                        match s.phase {
                            Phase::Dragging { moved, .. } => {
                                if !moved {
                                    // Single click selects the hovered window (PixPin smart-snap)
                                    if let Some(win_rect) = s.hover_window {
                                        s.selection = Some(win_rect);
                                    }
                                }

                                let valid = s
                                    .selection
                                    .map(|r| r.width() >= 8 && r.height() >= 8)
                                    .unwrap_or(false);

                                if !valid {
                                    s.selection = None;
                                    s.phase = Phase::Idle;
                                    s.update_hover_window();
                                    need_paint = true;
                                } else if s.options.instant_ocr {
                                    instant_action = Some(s.default_action());
                                } else {
                                    s.phase = Phase::Selected;
                                    s.rebuild_toolbar();
                                    need_paint = true;
                                }
                            }
                            Phase::Adjusting { .. } => {
                                s.phase = Phase::Selected;
                                s.rebuild_toolbar();
                                need_paint = true;
                            }
                            _ => {}
                        }
                    }
                });

                if let Some(act) = instant_action {
                    finish_and_close(hwnd, Some(act));
                } else if need_paint {
                    request_repaint(hwnd);
                }
                LRESULT(0)
            }

            WM_LBUTTONDBLCLK => {
                let (x, y) = unpack_point(lparam);
                let act = SESSION.with(|cell| {
                    let s = cell.borrow();
                    let s = s.as_ref()?;
                    if s.phase == Phase::Selected {
                        if s.hit_toolbar(x, y).is_some() {
                            return None;
                        }
                        if let Some(sel) = s.selection {
                            if sel.contains(x, y) {
                                return Some(s.default_action());
                            }
                        }
                    }
                    None
                });
                if let Some(a) = act {
                    finish_and_close(hwnd, Some(a));
                }
                LRESULT(0)
            }

            WM_RBUTTONDOWN => LRESULT(0),

            WM_RBUTTONUP => {
                let mut should_close = false;
                let mut need_paint = false;

                let _ = ReleaseCapture();
                SESSION.with(|cell| {
                    if let Some(ref mut s) = *cell.borrow_mut() {
                        match s.phase {
                            Phase::Idle => {
                                should_close = true;
                            }
                            Phase::Dragging { .. } | Phase::Selected | Phase::Adjusting { .. } => {
                                // PixPin right-click: undo current selection back to Idle
                                s.phase = Phase::Idle;
                                s.selection = None;
                                s.toolbar_buttons.clear();
                                s.toolbar_rect = None;
                                s.hovered_btn = None;
                                s.update_hover_window();
                                need_paint = true;
                            }
                        }
                    } else {
                        should_close = true;
                    }
                });

                if should_close {
                    finish_and_close(hwnd, None);
                } else if need_paint {
                    request_repaint(hwnd);
                }
                LRESULT(0)
            }

            WM_KEYDOWN => {
                let vk = wparam.0 as u16;
                let ctrl = is_ctrl_down();
                let shift = is_shift_down();

                if vk == VK_ESCAPE.0 {
                    finish_and_close(hwnd, None);
                    return LRESULT(0);
                }

                if vk == VK_TAB.0 {
                    SESSION.with(|cell| {
                        if let Some(ref mut s) = *cell.borrow_mut() {
                            s.options.copy_only = !s.options.copy_only;
                        }
                    });
                    request_repaint(hwnd);
                    return LRESULT(0);
                }

                if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                    let act = SESSION.with(|cell| {
                        let s = cell.borrow();
                        let s = s.as_ref()?;
                        if s.selection.is_some() {
                            Some(s.default_action())
                        } else {
                            None
                        }
                    });
                    if let Some(a) = act {
                        finish_and_close(hwnd, Some(a));
                    }
                    return LRESULT(0);
                }

                // Ctrl+C copy image, Ctrl+S save PNG, Ctrl+A select current monitor
                if ctrl && vk == b'C' as u16 {
                    let has_sel = SESSION.with(|c| {
                        c.borrow()
                            .as_ref()
                            .and_then(|s| s.selection)
                            .is_some()
                    });
                    if has_sel {
                        finish_and_close(hwnd, Some(OverlayAction::CopyImage));
                    }
                    return LRESULT(0);
                }

                if ctrl && vk == b'S' as u16 {
                    let has_sel = SESSION.with(|c| {
                        c.borrow()
                            .as_ref()
                            .and_then(|s| s.selection)
                            .is_some()
                    });
                    if has_sel {
                        finish_and_close(hwnd, Some(OverlayAction::SaveImage));
                    }
                    return LRESULT(0);
                }

                if ctrl && vk == b'A' as u16 {
                    SESSION.with(|cell| {
                        if let Some(ref mut s) = *cell.borrow_mut() {
                            let mon = s.captured.monitor_at(s.cursor_x, s.cursor_y);
                            s.selection = Some(mon.rect);
                            s.phase = Phase::Selected;
                            s.rebuild_toolbar();
                        }
                    });
                    request_repaint(hwnd);
                    return LRESULT(0);
                }

                // 1px (or 10px with Shift) arrow-key nudge in Selected state
                if vk == VK_LEFT.0 || vk == VK_RIGHT.0 || vk == VK_UP.0 || vk == VK_DOWN.0 {
                    let step = if shift { 10 } else { 1 };
                    let (dx, dy) = if vk == VK_LEFT.0 {
                        (-step, 0)
                    } else if vk == VK_RIGHT.0 {
                        (step, 0)
                    } else if vk == VK_UP.0 {
                        (0, -step)
                    } else {
                        (0, step)
                    };
                    let mut moved = false;
                    SESSION.with(|cell| {
                        if let Some(ref mut s) = *cell.borrow_mut() {
                            if s.phase == Phase::Selected {
                                if let Some(orig) = s.selection {
                                    s.selection = Some(apply_adjust(
                                        ResizeHandle::Move,
                                        orig,
                                        dx,
                                        dy,
                                        s.max_w(),
                                        s.max_h(),
                                    ));
                                    s.rebuild_toolbar();
                                    moved = true;
                                }
                            }
                        }
                    });
                    if moved {
                        request_repaint(hwnd);
                    }
                    return LRESULT(0);
                }

                DefWindowProcW(hwnd, msg, wparam, lparam)
            }

            WM_CAPTURECHANGED => {
                // Safely recover if external window stole capture mid-drag
                let mut need_paint = false;
                SESSION.with(|cell| {
                    if let Some(ref mut s) = *cell.borrow_mut() {
                        if matches!(s.phase, Phase::Adjusting { .. }) {
                            s.phase = Phase::Selected;
                            s.rebuild_toolbar();
                            need_paint = true;
                        }
                    }
                });
                if need_paint {
                    request_repaint(hwnd);
                }
                LRESULT(0)
            }

            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn ensure_window_on_main_thread() -> Result<HWND, String> {
        let existing = OVERLAY_HWND.load(Ordering::SeqCst);
        if existing != 0 {
            return Ok(HWND(existing as *mut c_void));
        }

        let class_name = class_name_wide();
        unsafe {
            if !CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                    lpfnWndProc: Some(wnd_proc),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
                    ..Default::default()
                };
                RegisterClassW(&wc);
            }

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )
            .map_err(|e| format!("创建原生截图窗口失败: {e}"))?;

            OVERLAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
            Ok(hwnd)
        }
    }

    pub fn is_active() -> bool {
        OVERLAY_ACTIVE.load(Ordering::SeqCst)
    }

    pub fn focus_on_main_thread() {
        let raw = OVERLAY_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let hwnd = HWND(raw as *mut c_void);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(Some(hwnd));
            }
        }
    }

    pub fn show_on_main_thread(
        app: &AppHandle,
        captured: CapturedScreen,
        options: OverlayOptions,
    ) -> Result<(), String> {
        let _ = APP_HANDLE.set(app.clone());
        let hwnd = ensure_window_on_main_thread()?;
        let buffers = build_gdi_buffers(&captured)?;
        let bounds = captured.bounds;

        let mut pt = POINT::default();
        let (cursor_x, cursor_y) = unsafe {
            if GetCursorPos(&mut pt).is_ok() {
                (
                    (pt.x - bounds.x).clamp(0, bounds.width as i32 - 1),
                    (pt.y - bounds.y).clamp(0, bounds.height as i32 - 1),
                )
            } else {
                (bounds.width as i32 / 2, bounds.height as i32 / 2)
            }
        };

        let mut session = OverlaySession {
            captured,
            buffers,
            options,
            phase: Phase::Idle,
            cursor_x,
            cursor_y,
            hover_window: None,
            selection: None,
            toolbar_buttons: Vec::new(),
            toolbar_rect: None,
            hovered_btn: None,
        };
        session.update_hover_window();

        SESSION.with(|cell| {
            *cell.borrow_mut() = Some(session);
        });
        OVERLAY_ACTIVE.store(true, Ordering::SeqCst);

        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                bounds.x,
                bounds.y,
                bounds.width as i32,
                bounds.height as i32,
                SWP_SHOWWINDOW,
            );
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            let _ = InvalidateRect(Some(hwnd), None, false);
        }

        Ok(())
    }

    pub fn close_on_main_thread() {
        let raw = OVERLAY_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            finish_and_close(hwnd, None);
        } else {
            SESSION.with(|cell| {
                *cell.borrow_mut() = None;
            });
            OVERLAY_ACTIVE.store(false, Ordering::SeqCst);
        }
    }

    pub fn destroy_on_main_thread() {
        SESSION.with(|cell| {
            *cell.borrow_mut() = None;
        });
        OVERLAY_ACTIVE.store(false, Ordering::SeqCst);
        let raw = OVERLAY_HWND.swap(0, Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(raw as *mut c_void));
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use win_impl::{
    close_on_main_thread, destroy_on_main_thread, focus_on_main_thread, is_active,
    show_on_main_thread,
};

#[cfg(not(target_os = "windows"))]
pub fn is_active() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn focus_on_main_thread() {}

#[cfg(not(target_os = "windows"))]
pub fn show_on_main_thread(
    _app: &AppHandle,
    _captured: CapturedScreen,
    _options: OverlayOptions,
) -> Result<(), String> {
    Err("原生截图遮罩仅支持 Windows 平台".into())
}

#[cfg(not(target_os = "windows"))]
pub fn close_on_main_thread() {}

#[cfg(not(target_os = "windows"))]
pub fn destroy_on_main_thread() {}
