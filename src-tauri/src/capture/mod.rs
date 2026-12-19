pub mod clipboard;
pub mod uia;

use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct VirtualScreenBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Physical pixel rectangle relative to the virtual screen origin `(0, 0)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl CaptureRect {
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// Monitor rectangle relative to virtual screen origin, plus its DPI scale factor.
#[derive(Debug, Clone, Copy)]
pub struct MonitorRect {
    pub rect: CaptureRect,
    pub dpi: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OcrRegion {
    /// Physical pixel X relative to the overlay window's top-left corner
    pub x: i32,
    /// Physical pixel Y relative to the overlay window's top-left corner
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Captured virtual desktop frame in raw 32-bit top-down BGRA8 pixels, plus Z-ordered visible
/// window rects and per-monitor rects for instant PixPin-style snapping and DPI-aware HUD layout.
#[derive(Debug, Clone)]
pub struct CapturedScreen {
    pub bounds: VirtualScreenBounds,
    pub pixels: Arc<Vec<u8>>,
    pub windows: Vec<CaptureRect>,
    pub monitors: Vec<MonitorRect>,
}

impl CapturedScreen {
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Crops a sub-region (relative to `bounds` origin) with safe clamping.
    pub fn crop_bgra8(&self, region: &OcrRegion) -> Result<(Vec<u8>, u32, u32), String> {
        let pixels = self.pixels();
        let max_w = self.bounds.width as i32;
        let max_h = self.bounds.height as i32;

        let x0 = region.x.clamp(0, max_w);
        let y0 = region.y.clamp(0, max_h);
        let rw = i32::try_from(region.width).unwrap_or(i32::MAX);
        let rh = i32::try_from(region.height).unwrap_or(i32::MAX);
        let x1 = region.x.saturating_add(rw).clamp(0, max_w);
        let y1 = region.y.saturating_add(rh).clamp(0, max_h);

        let cw = (x1 - x0).max(0) as u32;
        let ch = (y1 - y0).max(0) as u32;
        if cw < 4 || ch < 4 {
            return Err("选区过小，请重新框选".into());
        }

        let stride = (self.bounds.width as usize) * 4;
        let row_bytes = (cw as usize) * 4;
        let mut out = Vec::with_capacity(row_bytes * (ch as usize));

        for row in 0..(ch as usize) {
            let src_y = (y0 as usize) + row;
            let start = src_y * stride + (x0 as usize) * 4;
            let end = start + row_bytes;
            if end > pixels.len() {
                return Err("裁切越界".into());
            }
            out.extend_from_slice(&pixels[start..end]);
        }

        Ok((out, cw, ch))
    }

    /// Returns the monitor containing `(x, y)` (virtual-screen-relative), or the first monitor.
    pub fn monitor_at(&self, x: i32, y: i32) -> MonitorRect {
        for m in &self.monitors {
            if m.rect.contains(x, y) {
                return *m;
            }
        }
        self.monitors.first().copied().unwrap_or(MonitorRect {
            rect: CaptureRect {
                left: 0,
                top: 0,
                right: self.bounds.width as i32,
                bottom: self.bounds.height as i32,
            },
            dpi: 96,
        })
    }
}

#[cfg(target_os = "windows")]
pub fn get_virtual_screen_bounds() -> VirtualScreenBounds {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as u32;
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as u32;
        VirtualScreenBounds {
            x,
            y,
            width,
            height,
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn get_virtual_screen_bounds() -> VirtualScreenBounds {
    VirtualScreenBounds {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    }
}

/// Enumerates visible top-level windows in Z-order (front-to-back) using DWM extended frame bounds
/// to exclude invisible drop-shadow borders and cloaked UWP/virtual-desktop windows.
#[cfg(target_os = "windows")]
pub fn enumerate_visible_windows(bounds: VirtualScreenBounds) -> Vec<CaptureRect> {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible, GWL_EXSTYLE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    struct EnumCtx {
        bounds: VirtualScreenBounds,
        our_pid: u32,
        out: Vec<CaptureRect>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumCtx);

        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return BOOL(1);
        }

        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == ctx.our_pid {
            return BOOL(1);
        }

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        // Skip transparent click-through overlays and tiny helper tool windows
        if (ex_style & WS_EX_TRANSPARENT.0) != 0 {
            return BOOL(1);
        }

        // Skip cloaked windows (background UWP apps, other virtual desktops)
        let mut cloaked: u32 = 0;
        let cloak_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        )
        .is_ok();
        if cloak_ok && cloaked != 0 {
            return BOOL(1);
        }

        let mut r = RECT::default();
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut c_void,
            size_of::<RECT>() as u32,
        )
        .is_ok();
        if !dwm_ok && GetWindowRect(hwnd, &mut r).is_err() {
            return BOOL(1);
        }

        let max_w = ctx.bounds.width as i32;
        let max_h = ctx.bounds.height as i32;
        let left = (r.left - ctx.bounds.x).clamp(0, max_w);
        let top = (r.top - ctx.bounds.y).clamp(0, max_h);
        let right = (r.right - ctx.bounds.x).clamp(0, max_w);
        let bottom = (r.bottom - ctx.bounds.y).clamp(0, max_h);

        let w = right - left;
        let h = bottom - top;
        if w < 24 || h < 24 {
            return BOOL(1);
        }
        // Skip full-desktop Program Manager / Shell worker windows that would shadow desktop snapping
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 && w >= max_w && h >= max_h {
            return BOOL(1);
        }

        ctx.out.push(CaptureRect {
            left,
            top,
            right,
            bottom,
        });
        BOOL(1)
    }

    let mut ctx = EnumCtx {
        bounds,
        our_pid: unsafe { GetCurrentProcessId() },
        out: Vec::with_capacity(32),
    };

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }

    ctx.out
}

#[cfg(target_os = "windows")]
pub fn enumerate_monitors(bounds: VirtualScreenBounds) -> Vec<MonitorRect> {
    use std::mem::size_of;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    struct MonCtx {
        bounds: VirtualScreenBounds,
        out: Vec<MonitorRect>,
    }

    unsafe extern "system" fn mon_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _lprect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut MonCtx);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let r = info.rcMonitor;
            let max_w = ctx.bounds.width as i32;
            let max_h = ctx.bounds.height as i32;
            ctx.out.push(MonitorRect {
                rect: CaptureRect {
                    left: (r.left - ctx.bounds.x).clamp(0, max_w),
                    top: (r.top - ctx.bounds.y).clamp(0, max_h),
                    right: (r.right - ctx.bounds.x).clamp(0, max_w),
                    bottom: (r.bottom - ctx.bounds.y).clamp(0, max_h),
                },
                dpi: dpi_x.clamp(96, 384),
            });
        }
        BOOL(1)
    }

    let mut ctx = MonCtx {
        bounds,
        out: Vec::with_capacity(4),
    };

    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(mon_proc),
            LPARAM(&mut ctx as *mut MonCtx as isize),
        );
    }

    ctx.out
}

/// Captures the entire virtual desktop directly via `CreateDIBSection` + `BitBlt`,
/// avoiding the extra `CreateCompatibleBitmap` + `GetDIBits` copy.
#[cfg(target_os = "windows")]
pub fn capture_virtual_screen() -> Result<CapturedScreen, String> {
    use std::ffi::c_void;
    use std::mem::size_of;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
        SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
    };

    let bounds = get_virtual_screen_bounds();
    let width = bounds.width as i32;
    let height = bounds.height as i32;

    // Collect window & monitor metadata right before/alongside capture
    let windows = enumerate_visible_windows(bounds);
    let monitors = enumerate_monitors(bounds);

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("GetDC 失败".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleDC 失败".into());
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0);
        let Ok(dib) = dib else {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("CreateDIBSection 失败".into());
        };
        if dib.is_invalid() || bits_ptr.is_null() {
            if !dib.is_invalid() {
                let _ = DeleteObject(dib.into());
            }
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("CreateDIBSection 返回空指针".into());
        }

        let old_obj = SelectObject(mem_dc, dib.into());
        if old_obj.is_invalid() {
            let _ = DeleteObject(dib.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("SelectObject 失败".into());
        }

        let blt_ok = BitBlt(
            mem_dc,
            0,
            0,
            width,
            height,
            Some(screen_dc),
            bounds.x,
            bounds.y,
            SRCCOPY,
        );

        let pixel_bytes = (width as usize) * (height as usize) * 4;
        let pixels = if blt_ok.is_ok() {
            let src = std::slice::from_raw_parts(bits_ptr as *const u8, pixel_bytes);
            // Single memcpy out of GDI DIB memory into owned Rust Vec
            let mut buf = Vec::with_capacity(pixel_bytes);
            buf.extend_from_slice(src);
            Ok(buf)
        } else {
            Err("截屏 BitBlt 失败".to_string())
        };

        SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);

        let pixels = pixels?;

        Ok(CapturedScreen {
            bounds,
            pixels: Arc::new(pixels),
            windows,
            monitors,
        })
    }
}

#[cfg(not(target_os = "windows"))]
pub fn capture_virtual_screen() -> Result<CapturedScreen, String> {
    Err("屏幕捕获模块仅支持 Windows 平台".into())
}

/// Copies a cropped top-down BGRA8 image directly into the Windows clipboard as `CF_DIB`.
#[cfg(target_os = "windows")]
pub fn copy_bgra8_to_clipboard(bgra: &[u8], width: u32, height: u32) -> Result<(), String> {
    use std::mem::size_of;
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    const CF_DIB: u32 = 8;

    let row_bytes = (width as usize) * 4;
    let pixel_bytes = row_bytes * (height as usize);
    if bgra.len() < pixel_bytes || width == 0 || height == 0 {
        return Err("图像数据无效".into());
    }

    let header_size = size_of::<BITMAPINFOHEADER>();
    let total_size = header_size + pixel_bytes;

    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, total_size)
            .map_err(|e| format!("分配剪贴板内存失败: {e}"))?;
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return Err("锁定剪贴板内存失败".into());
        }

        // Write bottom-up BITMAPINFOHEADER for maximum compatibility across Windows apps
        let header = BITMAPINFOHEADER {
            biSize: header_size as u32,
            biWidth: width as i32,
            biHeight: height as i32,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: pixel_bytes as u32,
            ..Default::default()
        };
        std::ptr::copy_nonoverlapping(
            &header as *const BITMAPINFOHEADER as *const u8,
            ptr,
            header_size,
        );

        let dst_pixels = std::slice::from_raw_parts_mut(ptr.add(header_size), pixel_bytes);
        for y in 0..(height as usize) {
            let src_row = (height as usize - 1 - y) * row_bytes;
            let dst_row = y * row_bytes;
            dst_pixels[dst_row..dst_row + row_bytes]
                .copy_from_slice(&bgra[src_row..src_row + row_bytes]);
        }
        let _ = GlobalUnlock(hmem);

        if OpenClipboard(None).is_err() {
            let _ = GlobalFree(Some(hmem));
            return Err("打开剪贴板失败".into());
        }
        let _ = EmptyClipboard();
        let set_res = SetClipboardData(CF_DIB, Some(HANDLE(hmem.0)));
        let _ = CloseClipboard();

        if set_res.is_err() {
            let _ = GlobalFree(Some(hmem));
            return Err("写入图片到剪贴板失败".into());
        }
    }

    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn copy_bgra8_to_clipboard(_bgra: &[u8], _width: u32, _height: u32) -> Result<(), String> {
    Err("仅 Windows 支持复制图片到剪贴板".into())
}

/// Saves a cropped top-down BGRA8 image as an opaque RGB PNG into `dir`.
pub fn save_bgra8_to_png(
    bgra: &[u8],
    width: u32,
    height: u32,
    dir: &Path,
) -> Result<PathBuf, String> {
    let pixel_count = (width as usize) * (height as usize);
    if bgra.len() < pixel_count * 4 || width == 0 || height == 0 {
        return Err("图像数据无效".into());
    }

    fs::create_dir_all(dir).map_err(|e| format!("创建截图保存目录失败: {e}"))?;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("SnapTrans_{ts}.png"));

    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in bgra[..pixel_count * 4].chunks_exact(4) {
        rgb.push(px[2]); // R
        rgb.push(px[1]); // G
        rgb.push(px[0]); // B
    }

    let file = File::create(&path).map_err(|e| format!("创建 PNG 文件失败: {e}"))?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("写入 PNG 头失败: {e}"))?;
    writer
        .write_image_data(&rgb)
        .map_err(|e| format!("写入 PNG 像素失败: {e}"))?;

    Ok(path)
}

/// Returns the monitor work area `(left, top, right, bottom)` in physical pixels for a screen point.
#[cfg(target_os = "windows")]
pub fn get_monitor_work_area_for_point(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    use std::mem::size_of;
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let r = info.rcWork;
            Some((r.left, r.top, r.right, r.bottom))
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn get_monitor_work_area_for_point(_x: i32, _y: i32) -> Option<(i32, i32, i32, i32)> {
    None
}

/// Waits briefly for modifier keys (Alt/Ctrl/Shift/Win) to release, capped to avoid sluggish UX.
#[cfg(target_os = "windows")]
pub fn wait_for_modifiers_release(max_wait_ms: u64) {
    use std::thread;
    use std::time::{Duration, Instant};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };

    let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
    let modifiers = [
        VK_MENU.0 as i32,
        VK_CONTROL.0 as i32,
        VK_SHIFT.0 as i32,
        VK_LWIN.0 as i32,
        VK_RWIN.0 as i32,
    ];

    while Instant::now() < deadline {
        let any_down = unsafe {
            modifiers
                .iter()
                .any(|&vk| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0)
        };
        if !any_down {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(target_os = "windows"))]
pub fn wait_for_modifiers_release(_max_wait_ms: u64) {}

/// Releases held Alt/Shift/Win modifiers, then simulates a clean Ctrl+<key>.
#[cfg(target_os = "windows")]
fn simulate_ctrl_key(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };

    let make_key = |vk, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };

    let mut inputs = Vec::with_capacity(8);
    unsafe {
        for vk in [VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN] {
            if (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 {
                inputs.push(make_key(vk, KEYEVENTF_KEYUP));
            }
        }
        inputs.push(make_key(VK_CONTROL, Default::default()));
        inputs.push(make_key(key, Default::default()));
        inputs.push(make_key(key, KEYEVENTF_KEYUP));
        inputs.push(make_key(VK_CONTROL, KEYEVENTF_KEYUP));
        let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        if sent == 0 {
            return Err("目标窗口权限较高（UIPI 隔离），无法自动模拟按键".into());
        }
    }
    Ok(())
}

/// Releases Alt/Shift/Win if currently held down, then simulates a clean Ctrl+C.
#[cfg(target_os = "windows")]
pub fn simulate_copy_shortcut() -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_C;
    simulate_ctrl_key(VK_C)
}

#[cfg(not(target_os = "windows"))]
pub fn simulate_copy_shortcut() -> Result<(), String> {
    Ok(())
}

/// Injects a clean Ctrl+V keypress into the active foreground application.
#[cfg(target_os = "windows")]
pub fn simulate_paste_shortcut() -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_V;
    simulate_ctrl_key(VK_V)
}

#[cfg(not(target_os = "windows"))]
pub fn simulate_paste_shortcut() -> Result<(), String> {
    Ok(())
}

/// Returns true if the current foreground window belongs to SnapTrans itself.
#[cfg(target_os = "windows")]
pub fn is_foreground_our_process() -> bool {
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_foreground_our_process() -> bool {
    false
}

/// Returns true if the foreground process is a terminal, shell, or user-excluded app
/// where injecting Ctrl+C could send SIGINT or interfere with workflows.
#[cfg(target_os = "windows")]
pub fn is_foreground_blacklisted_for_auto_copy(extra_blacklist: &[String]) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    const BUILTIN_BLACKLIST: &[&str] = &[
        "windowsterminal.exe",
        "cmd.exe",
        "powershell.exe",
        "pwsh.exe",
        "conhost.exe",
        "mintty.exe",
        "wezterm-gui.exe",
        "alacritty.exe",
        "explorer.exe",
    ];

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok || len == 0 {
            return false;
        }
        let full_path = String::from_utf16_lossy(&buf[..len as usize]);
        let name = full_path
            .rsplit('\\')
            .next()
            .unwrap_or(&full_path)
            .to_ascii_lowercase();

        if BUILTIN_BLACKLIST.iter().any(|&b| b == name) {
            return true;
        }
        extra_blacklist.iter().any(|entry| {
            let trimmed = entry.trim().to_ascii_lowercase();
            !trimmed.is_empty() && (trimmed == name || format!("{trimmed}.exe") == name)
        })
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_foreground_blacklisted_for_auto_copy(_extra_blacklist: &[String]) -> bool {
    false
}

/// Returns the current Windows clipboard sequence number to detect real clipboard updates.
#[cfg(target_os = "windows")]
pub fn get_clipboard_sequence_number() -> u32 {
    use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
    unsafe { GetClipboardSequenceNumber() }
}

#[cfg(not(target_os = "windows"))]
pub fn get_clipboard_sequence_number() -> u32 {
    0
}
