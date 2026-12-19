use serde::Deserialize;
use serde_json::json;
use std::time::{Duration, Instant};

use crate::assets::validate_remote_endpoint;
use crate::error::{AppError, AppResult};
use crate::ocr::rapid::encode_bgra8_as_png_base64;
use crate::providers::shared_http_client;

const REMOTE_OCR_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BASE64_BYTES: usize = 14 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct RemoteOcrResponse {
    #[serde(default)]
    text: String,
}

async fn post_ocr_base64(base_url: &str, key: &str, image_base64: &str) -> AppResult<String> {
    let trimmed_url = base_url.trim().trim_end_matches('/');
    validate_remote_endpoint(trimmed_url, "远程 OCR 服务器")?;
    let trimmed_key = key.trim();
    if trimmed_key.is_empty() {
        return Err(AppError::auth("未配置远程 OCR Token"));
    }

    let endpoint = format!("{trimmed_url}/ocr");
    let resp = shared_http_client()
        .post(&endpoint)
        .bearer_auth(trimmed_key)
        .timeout(REMOTE_OCR_TIMEOUT)
        .json(&json!({ "image_base64": image_base64 }))
        .send()
        .await
        .map_err(|e| AppError::network(format!("远程 OCR 连接失败: {e}")))?;

    let status = resp.status();
    if status.as_u16() == 401 {
        return Err(AppError::auth("OCR Token 无效（401）"));
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let preview: String = body.chars().take(200).collect();
        return Err(AppError::from_http_status(
            status.as_u16(),
            format!("远程 OCR 请求失败 ({status}): {preview}"),
        ));
    }

    let parsed: RemoteOcrResponse = resp
        .json()
        .await
        .map_err(|e| AppError::engine(format!("解析远程 OCR 响应失败: {e}")))?;
    Ok(parsed.text)
}

pub async fn recognize_base64(
    base_url: &str,
    key: &str,
    image_base64: &str,
) -> AppResult<String> {
    let b64 = match image_base64.find(',') {
        Some(idx) if image_base64[..idx].contains("base64") => &image_base64[idx + 1..],
        _ => image_base64,
    };
    if b64.trim().is_empty() {
        return Err(AppError::config("图片数据为空"));
    }
    if b64.len() > MAX_BASE64_BYTES {
        return Err(AppError::config("图片过大，请裁剪或缩小后重试"));
    }
    post_ocr_base64(base_url, key, b64).await
}

pub async fn recognize_bgra8(
    base_url: &str,
    key: &str,
    bgra: &[u8],
    w: u32,
    h: u32,
) -> AppResult<String> {
    let png_b64 = encode_bgra8_as_png_base64(bgra, w, h);
    if png_b64.is_empty() {
        return Err(AppError::config("选区图像为空"));
    }
    if png_b64.len() > MAX_BASE64_BYTES {
        return Err(AppError::config("选区图片过大"));
    }
    post_ocr_base64(base_url, key, &png_b64).await
}

pub async fn test_connection(base_url: &str, api_key: &str) -> AppResult<String> {
    let w = 40u32;
    let h = 20u32;
    let bgra = vec![0xFFu8; (w * h * 4) as usize];
    let png_b64 = encode_bgra8_as_png_base64(&bgra, w, h);
    let started = Instant::now();
    let _ = post_ocr_base64(base_url, api_key, &png_b64).await?;
    let elapsed_ms = started.elapsed().as_millis();
    Ok(format!("连接成功，用时 {elapsed_ms}ms"))
}
