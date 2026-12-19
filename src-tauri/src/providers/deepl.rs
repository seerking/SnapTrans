use crate::config::ProviderConfig;
use crate::error::{AppError, AppResult};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use tauri::AppHandle;

use super::common::{client_for_url, emit_chunk, is_local_url, truncate_snippet};
use super::types::TranslateChunkEvent;

#[derive(Debug, Deserialize)]
pub(super) struct DeepLResponse {
    pub(super) translations: Vec<DeepLTranslation>,
}

#[derive(Debug, Deserialize)]
pub(super) struct DeepLTranslation {
    pub(super) text: String,
}

pub(super) async fn translate_deepl(
    app: &AppHandle,
    provider: &ProviderConfig,
    request_id: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
) -> AppResult<()> {
    let endpoint = provider.base_url.trim();
    let api_key = provider.api_key.trim();
    if api_key.is_empty() && !is_local_url(endpoint) {
        return Err(AppError::auth(format!(
            "请先在设置中填写「{}」的 API Key",
            provider.name
        )));
    }

    let mapped_target = match target_lang {
        "zh-CN" => "ZH-HANS",
        "zh-TW" => "ZH-HANT",
        other => other,
    };

    let mut payload = json!({
        "text": [text],
        "target_lang": mapped_target.to_uppercase(),
    });
    if source_lang != "auto" {
        payload["source_lang"] = json!(source_lang
            .split('-')
            .next()
            .unwrap_or(source_lang)
            .to_uppercase());
    }

    let mut req = client_for_url(endpoint)
        .post(endpoint)
        .timeout(Duration::from_secs(20));
    if !api_key.is_empty() {
        req = req.header("Authorization", format!("DeepL-Auth-Key {api_key}"));
    }

    let response = req
        .json(&payload)
        .send()
        .await
        .map_err(|e| AppError::network(format!("DeepL 请求失败: {e}")))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(AppError::from_http_status(
            status.as_u16(),
            format!("DeepL 返回错误 ({status}): {}", truncate_snippet(&body, 512)),
        ));
    }

    let parsed: DeepLResponse = response
        .json()
        .await
        .map_err(|e| AppError::engine(format!("解析 DeepL 响应失败: {e}")))?;

    let translated = parsed
        .translations
        .into_iter()
        .map(|t| t.text)
        .collect::<Vec<_>>()
        .join("\n");

    emit_chunk(
        app,
        TranslateChunkEvent {
            request_id: request_id.to_string(),
            delta: translated,
            done: true,
            error: None,
        },
    );

    Ok(())
}
