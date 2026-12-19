pub mod layout;
pub mod rapid;
pub mod remote;

/// OCR module: primary offline RapidOCR (PP-OCR ONNX) with zero-dependency Windows.Media.Ocr fallback.

/// Decodes a Base64 string (stripping optional `data:image/...;base64,` prefix and whitespace).
pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let raw = match input.find(",") {
        Some(idx) if input[..idx].contains("base64") => &input[idx + 1..],
        _ => input,
    };
    let mut out = Vec::with_capacity((raw.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;

    for &b in raw.as_bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return Err("无效的 Base64 图片数据".into()),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

/// Decodes a PNG byte buffer into opaque top-down BGRA8 pixels `(pixels, width, height)`.
pub fn decode_png_to_bgra8(png_bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("解析 PNG 图片失败: {e}"))?;
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| "PNG 图片尺寸异常".to_string())?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("读取 PNG 像素失败: {e}"))?;
    let samples = &buf[..info.buffer_size()];
    let w = info.width;
    let h = info.height;
    let pixel_count = (w as usize).saturating_mul(h as usize);
    let mut bgra = Vec::with_capacity(pixel_count * 4);

    match info.color_type {
        png::ColorType::Rgba => {
            for px in samples.chunks_exact(4) {
                // Composite onto white background so transparent PNG text remains readable
                let a = px[3] as u32;
                let inv = 255 - a;
                let r = ((px[0] as u32 * a + 255 * inv) / 255) as u8;
                let g = ((px[1] as u32 * a + 255 * inv) / 255) as u8;
                let b = ((px[2] as u32 * a + 255 * inv) / 255) as u8;
                bgra.extend_from_slice(&[b, g, r, 0xFF]);
            }
        }
        png::ColorType::Rgb => {
            for px in samples.chunks_exact(3) {
                bgra.extend_from_slice(&[px[2], px[1], px[0], 0xFF]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in samples.chunks_exact(2) {
                let a = px[1] as u32;
                let inv = 255 - a;
                let v = ((px[0] as u32 * a + 255 * inv) / 255) as u8;
                bgra.extend_from_slice(&[v, v, v, 0xFF]);
            }
        }
        png::ColorType::Grayscale => {
            for &v in samples {
                bgra.extend_from_slice(&[v, v, v, 0xFF]);
            }
        }
        other => {
            return Err(format!("不支持的 PNG 色彩格式: {other:?}"));
        }
    }

    Ok((bgra, w, h))
}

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
        .join()
        .map_err(|e| format!("等待 OCR 结果失败: {e}"))?;

    if let Ok(lines) = result.Lines() {
        let mut blocks: Vec<layout::OcrTextBlock> = Vec::new();
        let mut fallback_lines: Vec<String> = Vec::new();
        let mut all_have_bbox = true;

        for line in lines {
            if let Ok(raw) = line.Text() {
                let cleaned = clean_ocr_line(&raw.to_string());
                if cleaned.is_empty() {
                    continue;
                }
                fallback_lines.push(cleaned.clone());

                let mut x0 = f64::INFINITY;
                let mut y0 = f64::INFINITY;
                let mut x1 = f64::NEG_INFINITY;
                let mut y1 = f64::NEG_INFINITY;
                if let Ok(words) = line.Words() {
                    for word in words {
                        if let Ok(rect) = word.BoundingRect() {
                            let rx0 = rect.X as f64;
                            let ry0 = rect.Y as f64;
                            let rx1 = (rect.X + rect.Width) as f64;
                            let ry1 = (rect.Y + rect.Height) as f64;
                            x0 = x0.min(rx0);
                            y0 = y0.min(ry0);
                            x1 = x1.max(rx1);
                            y1 = y1.max(ry1);
                        }
                    }
                }
                if x0.is_finite() && y0.is_finite() && x1 > x0 && y1 > y0 {
                    blocks.push(layout::OcrTextBlock::from_bbox(cleaned, x0, y0, x1, y1));
                } else {
                    all_have_bbox = false;
                }
            }
        }

        if all_have_bbox && !blocks.is_empty() {
            let merged = layout::merge_text_blocks(&blocks);
            if !merged.is_empty() {
                return Ok(merged);
            }
        }

        let mut merged = String::new();
        for cleaned in fallback_lines {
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
