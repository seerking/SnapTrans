pub mod rapid;
pub mod remote;

/// OCR module: primary offline RapidOCR (PP-OCR ONNX) with zero-dependency Windows.Media.Ocr fallback.

#[cfg(target_os = "windows")]
fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x303F | 0xFF00..=0xFFEF | 0x3040..=0x30FF
    )
}

#[cfg(target_os = "windows")]
fn clean_ocr_line(line: &str) -> String {
    let chars: Vec<char> = line.trim().chars().collect();
    let mut out = String::with_capacity(line.len());
    for i in 0..chars.len() {
        let c = chars[i];
        if c == ' ' && i > 0 && i + 1 < chars.len() && (is_cjk(chars[i - 1]) || is_cjk(chars[i + 1]))
        {
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(target_os = "windows")]
fn scale_bgra8(src: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> (Vec<u8>, u32, u32) {
    if w == 0 || h == 0 || nw == 0 || nh == 0 || src.len() < (w as usize) * (h as usize) * 4 {
        return (Vec::new(), 0, 0);
    }
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];
    let x_ratio = if nw > 1 {
        (w - 1) as f32 / (nw - 1) as f32
    } else {
        0.0
    };
    let y_ratio = if nh > 1 {
        (h - 1) as f32 / (nh - 1) as f32
    } else {
        0.0
    };
    let w_us = w as usize;
    let h_max = (h - 1) as usize;
    let w_max = (w - 1) as usize;

    for y in 0..nh as usize {
        let fy = (y as f32) * y_ratio;
        let y0 = (fy.floor() as usize).min(h_max);
        let y1 = (y0 + 1).min(h_max);
        let wy = fy - (y0 as f32);
        let wy0 = 1.0 - wy;

        for x in 0..nw as usize {
            let fx = (x as f32) * x_ratio;
            let x0 = (fx.floor() as usize).min(w_max);
            let x1 = (x0 + 1).min(w_max);
            let wx = fx - (x0 as f32);
            let wx0 = 1.0 - wx;

            let i00 = (y0 * w_us + x0) * 4;
            let i10 = (y0 * w_us + x1) * 4;
            let i01 = (y1 * w_us + x0) * 4;
            let i11 = (y1 * w_us + x1) * 4;
            let dst_idx = (y * (nw as usize) + x) * 4;

            for c in 0..3 {
                let top = src[i00 + c] as f32 * wx0 + src[i10 + c] as f32 * wx;
                let bot = src[i01 + c] as f32 * wx0 + src[i11 + c] as f32 * wx;
                dst[dst_idx + c] = (top * wy0 + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
            dst[dst_idx + 3] = 0xFF;
        }
    }
    (dst, nw, nh)
}

#[cfg(target_os = "windows")]
fn should_join_hyphen(merged: &str, next_line: &str) -> bool {
    if !merged.ends_with('-') {
        return false;
    }
    let prev_char = merged[..merged.len() - 1].chars().next_back();
    let next_char = next_line.chars().next();
    matches!(prev_char, Some(p) if p.is_ascii_alphabetic())
        && matches!(next_char, Some(n) if n.is_ascii_lowercase())
}

#[cfg(target_os = "windows")]
struct ThreadComGuard(bool);

#[cfg(target_os = "windows")]
impl Drop for ThreadComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn ensure_thread_com_initialized() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    thread_local! {
        static COM_INIT: ThreadComGuard = {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            ThreadComGuard(hr.is_ok())
        };
    }
    COM_INIT.with(|_| {});
}

#[cfg(target_os = "windows")]
pub fn recognize_windows_bgra8(bgra: &[u8], width: u32, height: u32) -> Result<String, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;

    if width == 0 || height == 0 || bgra.len() < (width as usize) * (height as usize) * 4 {
        return Err("无效的截屏图像区域".into());
    }

    ensure_thread_com_initialized();

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("无法初始化 Windows OCR 引擎: {e}"))?;

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).max(512);
    let (mut pixels, w, h) = if width > max_dim || height > max_dim {
        let scale = (max_dim as f64) / (width.max(height) as f64);
        let nw = ((width as f64) * scale).round().max(1.0) as u32;
        let nh = ((height as f64) * scale).round().max(1.0) as u32;
        scale_bgra8(bgra, width, height, nw, nh)
    } else if height < 120 && width * 2 <= max_dim && height * 2 <= max_dim {
        // 2x bilinear upscale small single-line/caption crops to improve Windows OCR accuracy
        scale_bgra8(bgra, width, height, width * 2, height * 2)
    } else {
        (bgra.to_vec(), width, height)
    };

    for px in pixels.chunks_exact_mut(4) {
        px[3] = 0xFF;
    }

    let writer = DataWriter::new().map_err(|e| format!("DataWriter 创建失败: {e}"))?;
    writer
        .WriteBytes(&pixels)
        .map_err(|e| format!("写入图像字节失败: {e}"))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| format!("DetachBuffer 失败: {e}"))?;

    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
    )
    .map_err(|e| format!("创建 SoftwareBitmap 失败: {e}"))?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("调用 RecognizeAsync 失败: {e}"))?
        .get()
        .map_err(|e| format!("等待 OCR 结果失败: {e}"))?;

    if let Ok(lines) = result.Lines() {
        let mut merged = String::new();
        for line in lines {
            if let Ok(raw) = line.Text() {
                let cleaned = clean_ocr_line(&raw.to_string());
                if cleaned.is_empty() {
                    continue;
                }
                if should_join_hyphen(&merged, &cleaned) {
                    merged.pop();
                    merged.push_str(&cleaned);
                } else {
                    if !merged.is_empty() {
                        merged.push('\n');
                    }
                    merged.push_str(&cleaned);
                }
            }
        }
        if !merged.is_empty() {
            return Ok(merged);
        }
    }

    let text = result
        .Text()
        .map_err(|e| format!("读取 OCR 文本失败: {e}"))?;
    Ok(text.to_string())
}

#[cfg(not(target_os = "windows"))]
pub fn recognize_windows_bgra8(_bgra: &[u8], width: u32, height: u32) -> Result<String, String> {
    Err(format!(
        "Windows.Media.Ocr 仅支持 Windows 平台（当前请求区域: {width}x{height}）"
    ))
}
