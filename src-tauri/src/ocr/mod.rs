pub mod rapid;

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
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..nh {
        let sy = ((y as u64) * (h as u64) / (nh as u64)).min((h - 1) as u64) as usize;
        for x in 0..nw {
            let sx = ((x as u64) * (w as u64) / (nw as u64)).min((w - 1) as u64) as usize;
            let src_idx = (sy * (w as usize) + sx) * 4;
            let dst_idx = ((y as usize) * (nw as usize) + (x as usize)) * 4;
            dst[dst_idx..dst_idx + 4].copy_from_slice(&src[src_idx..src_idx + 4]);
        }
    }
    (dst, nw, nh)
}

#[cfg(target_os = "windows")]
pub fn recognize_windows_bgra8(bgra: &[u8], width: u32, height: u32) -> Result<String, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("无法初始化 Windows OCR 引擎: {e}"))?;

    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).max(512);
    let (mut pixels, w, h) = if width > max_dim || height > max_dim {
        let scale = (max_dim as f64) / (width.max(height) as f64);
        let nw = ((width as f64) * scale).round().max(1.0) as u32;
        let nh = ((height as f64) * scale).round().max(1.0) as u32;
        scale_bgra8(bgra, width, height, nw, nh)
    } else if height < 120 && width * 2 <= max_dim && height * 2 <= max_dim {
        // 2x upscale small single-line/caption crops to improve Windows OCR accuracy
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
                if merged.ends_with('-') && !cleaned.starts_with(' ') {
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
