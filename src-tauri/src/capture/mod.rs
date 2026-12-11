use serde::{Deserialize, Serialize};
use std::sync::Arc;

const BMP_HEADER_LEN: usize = 54;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct VirtualScreenBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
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

/// Single-allocation captured screen buffer: 54-byte 32-bit top-down BMP header followed
/// directly by raw BGRA8 pixels, wrapped in Arc to eliminate lock-held clones.
#[derive(Debug, Clone)]
pub struct CapturedScreen {
    pub bounds: VirtualScreenBounds,
    pub bmp: Arc<Vec<u8>>,
}

impl CapturedScreen {
    pub fn pixels(&self) -> &[u8] {
        if self.bmp.len() > BMP_HEADER_LEN {
            &self.bmp[BMP_HEADER_LEN..]
        } else {
            &[]
        }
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
}

#[cfg(target_os = "windows")]
fn write_bmp_header(dst: &mut [u8], w: u32, h: u32, pixel_bytes: u32) {
    let file_size = (BMP_HEADER_LEN as u32).saturating_add(pixel_bytes);
    dst[0..2].copy_from_slice(b"BM");
    dst[2..6].copy_from_slice(&file_size.to_le_bytes());
    dst[6..10].copy_from_slice(&0u32.to_le_bytes());
    dst[10..14].copy_from_slice(&(BMP_HEADER_LEN as u32).to_le_bytes());

    dst[14..18].copy_from_slice(&40u32.to_le_bytes());
    dst[18..22].copy_from_slice(&(w as i32).to_le_bytes());
    dst[22..26].copy_from_slice(&(-(h as i32)).to_le_bytes()); // top-down DIB
    dst[26..28].copy_from_slice(&1u16.to_le_bytes());
    dst[28..30].copy_from_slice(&32u16.to_le_bytes());
    dst[30..34].copy_from_slice(&0u32.to_le_bytes());
    dst[34..38].copy_from_slice(&pixel_bytes.to_le_bytes());
    dst[38..42].copy_from_slice(&0i32.to_le_bytes());
    dst[42..46].copy_from_slice(&0i32.to_le_bytes());
    dst[46..50].copy_from_slice(&0u32.to_le_bytes());
    dst[50..54].copy_from_slice(&0u32.to_le_bytes());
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

/// Captures the entire virtual desktop directly into a single BMP+BGRA8 buffer.
#[cfg(target_os = "windows")]
pub fn capture_virtual_screen() -> Result<CapturedScreen, String> {
    use std::mem::size_of;
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };

    let bounds = get_virtual_screen_bounds();
    let width = bounds.width as i32;
    let height = bounds.height as i32;

    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("GetDC 失败".into());
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_invalid() {
            ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleDC 失败".into());
        }
        let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
        if bitmap.is_invalid() {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("CreateCompatibleBitmap 失败".into());
        }
        let old_obj = SelectObject(mem_dc, bitmap);
        if old_obj.is_invalid() {
            let _ = DeleteObject(bitmap);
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
            screen_dc,
            bounds.x,
            bounds.y,
            SRCCOPY,
        );

        // Win32 GDI contract: bitmap MUST NOT be selected into any DC when calling GetDIBits
        SelectObject(mem_dc, old_obj);

        if blt_ok.is_err() {
            let _ = DeleteObject(bitmap);
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
            return Err("截屏 BitBlt 失败".into());
        }

        let mut bmi = BITMAPINFO {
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

        let pixel_bytes = (width as usize) * (height as usize) * 4;
        let mut bmp = vec![0u8; BMP_HEADER_LEN + pixel_bytes];
        write_bmp_header(
            &mut bmp[..BMP_HEADER_LEN],
            bounds.width,
            bounds.height,
            pixel_bytes as u32,
        );

        let lines = GetDIBits(
            mem_dc,
            bitmap,
            0,
            height as u32,
            Some(bmp[BMP_HEADER_LEN..].as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );

        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);

        if lines == 0 {
            return Err("截屏读取像素失败".into());
        }

        Ok(CapturedScreen {
            bounds,
            bmp: Arc::new(bmp),
        })
    }
}

#[cfg(not(target_os = "windows"))]
pub fn capture_virtual_screen() -> Result<CapturedScreen, String> {
    Err("屏幕捕获模块仅支持 Windows 平台".into())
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
