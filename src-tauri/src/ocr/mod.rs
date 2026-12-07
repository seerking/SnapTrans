/// OCR module backed by Windows native `Windows.Media.Ocr` on Windows targets.
///
/// Accepts raw BGRA8 pixel data and image dimensions, returning recognized text.

#[cfg(target_os = "windows")]
pub fn recognize_bgra8(bgra: &[u8], width: u32, height: u32) -> Result<String, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("无法初始化 Windows OCR 引擎: {e}"))?;

    let writer = DataWriter::new().map_err(|e| format!("DataWriter 创建失败: {e}"))?;
    writer
        .WriteBytes(bgra)
        .map_err(|e| format!("写入图像字节失败: {e}"))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| format!("DetachBuffer 失败: {e}"))?;

    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
    )
    .map_err(|e| format!("创建 SoftwareBitmap 失败: {e}"))?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("调用 RecognizeAsync 失败: {e}"))?
        .get()
        .map_err(|e| format!("等待 OCR 结果失败: {e}"))?;

    let text = result
        .Text()
        .map_err(|e| format!("读取 OCR 文本失败: {e}"))?;
    Ok(text.to_string())
}

#[cfg(not(target_os = "windows"))]
pub fn recognize_bgra8(_bgra: &[u8], width: u32, height: u32) -> Result<String, String> {
    Err(format!(
        "Windows.Media.Ocr 仅支持 Windows 平台（当前请求区域: {width}x{height}）"
    ))
}
