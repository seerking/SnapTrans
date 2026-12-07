use serde::{Deserialize, Serialize};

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

#[derive(Debug, Clone)]
pub struct CapturedScreen {
    pub bounds: VirtualScreenBounds,
    pub bgra: Vec<u8>,
}

impl CapturedScreen {
    /// Crops a sub-region (relative to `bounds` origin) with safe clamping.
    pub fn crop_bgra8(&self, region: &OcrRegion) -> Result<(Vec<u8>, u32, u32), String> {
        let max_w = self.bounds.width as i32;
        let max_h = self.bounds.height as i32;

        let x0 = region.x.clamp(0, max_w);
        let y0 = region.y.clamp(0, max_h);
        let x1 = (region.x + region.width as i32).clamp(0, max_w);
        let y1 = (region.y + region.height as i32).clamp(0, max_h);

        let cw = (x1 - x0) as u32;
        let ch = (y1 - y0) as u32;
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
            if end > self.bgra.len() {
                return Err("裁切越界".into());
            }
            out.extend_from_slice(&self.bgra[start..end]);
        }

        Ok((out, cw, ch))
    }

    /// Encodes the captured BGRA8 buffer as raw 32-bit top-down BMP bytes (zero compression, zero base64).
    pub fn to_bmp_bytes(&self) -> Vec<u8> {
        let w = self.bounds.width;
        let h = self.bounds.height;
        let pixel_bytes = self.bgra.len() as u32;
        let file_size = 54u32.saturating_add(pixel_bytes);

        let mut bmp = Vec::with_capacity(file_size as usize);
        // BITMAPFILEHEADER (14 bytes)
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&file_size.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes()); // reserved
        bmp.extend_from_slice(&54u32.to_le_bytes()); // pixel offset

        // BITMAPINFOHEADER (40 bytes)
        bmp.extend_from_slice(&40u32.to_le_bytes()); // header size
        bmp.extend_from_slice(&(w as i32).to_le_bytes());
        bmp.extend_from_slice(&(-(h as i32)).to_le_bytes()); // negative height => top-down DIB
        bmp.extend_from_slice(&1u16.to_le_bytes()); // planes
        bmp.extend_from_slice(&32u16.to_le_bytes()); // bpp (BGRA)
        bmp.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        bmp.extend_from_slice(&pixel_bytes.to_le_bytes());
        bmp.extend_from_slice(&0i32.to_le_bytes());
        bmp.extend_from_slice(&0i32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());

        bmp.extend_from_slice(&self.bgra);
        bmp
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

/// Captures the entire virtual desktop (all monitors) as BGRA8 pixels before showing the overlay.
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
        let bitmap = CreateCompatibleBitmap(screen_dc, width, height);
        let old_obj = SelectObject(mem_dc, bitmap);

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

        let mut bmi = BITMAPINFO {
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

        let mut buffer = vec![0u8; (width as usize) * (height as usize) * 4];
        let lines = GetDIBits(
            mem_dc,
            bitmap,
            0,
            height as u32,
            Some(buffer.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        );

        SelectObject(mem_dc, old_obj);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);

        if blt_ok.is_err() || lines == 0 {
            return Err("截屏读取像素失败".into());
        }

        Ok(CapturedScreen {
            bounds,
            bgra: buffer,
        })
    }
}

#[cfg(not(target_os = "windows"))]
pub fn capture_virtual_screen() -> Result<CapturedScreen, String> {
    Err("屏幕捕获模块仅支持 Windows 平台".into())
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

/// Releases Alt/Shift only if currently held down, then simulates a clean Ctrl+C.
#[cfg(target_os = "windows")]
pub fn simulate_copy_shortcut() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        VK_C, VK_CONTROL, VK_MENU, VK_SHIFT,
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

    let mut inputs = Vec::with_capacity(6);
    unsafe {
        if (GetAsyncKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 {
            inputs.push(make_key(VK_MENU, KEYEVENTF_KEYUP));
        }
        if (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 {
            inputs.push(make_key(VK_SHIFT, KEYEVENTF_KEYUP));
        }
        inputs.push(make_key(VK_CONTROL, Default::default()));
        inputs.push(make_key(VK_C, Default::default()));
        inputs.push(make_key(VK_C, KEYEVENTF_KEYUP));
        inputs.push(make_key(VK_CONTROL, KEYEVENTF_KEYUP));
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn simulate_copy_shortcut() {}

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
