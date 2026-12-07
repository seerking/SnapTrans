use crate::commands::AppState;
use crate::config::{ProviderConfig, ProviderKind};
use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateChunkEvent {
    pub request_id: String,
    pub delta: String,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiStreamChunk {
    choices: Vec<OpenAiStreamChoice>,
}

#[derive(Debug, Deserialize)]
struct OpenAiStreamChoice {
    delta: OpenAiDelta,
}

#[derive(Debug, Deserialize)]
struct OpenAiDelta {
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeepLResponse {
    translations: Vec<DeepLTranslation>,
}

#[derive(Debug, Deserialize)]
struct DeepLTranslation {
    text: String,
}

fn target_lang_zh_name(code: &str) -> &'static str {
    match code {
        "zh-CN" => "简体中文",
        "zh-TW" => "繁体中文",
        "en" => "英语",
        "ja" => "日语",
        "ko" => "韩语",
        "fr" => "法语",
        "de" => "德语",
        "es" => "西班牙语",
        _ => "简体中文",
    }
}

fn target_lang_en_name(code: &str) -> &'static str {
    match code {
        "zh-CN" => "Simplified Chinese",
        "zh-TW" => "Traditional Chinese",
        "en" => "English",
        "ja" => "Japanese",
        "ko" => "Korean",
        "fr" => "French",
        "de" => "German",
        "es" => "Spanish",
        _ => "English",
    }
}

pub async fn translate_stream(
    app: AppHandle,
    provider: ProviderConfig,
    request_id: String,
    text: String,
    source_lang: String,
    target_lang: String,
) {
    let result = match provider.kind {
        ProviderKind::OpenaiCompatible => {
            translate_openai_stream(&app, &provider, &request_id, &text, &source_lang, &target_lang)
                .await
        }
        ProviderKind::Deepl => {
            translate_deepl(&app, &provider, &request_id, &text, &source_lang, &target_lang).await
        }
        ProviderKind::LocalHunyuan => {
            translate_local_hunyuan(&app, &request_id, &text, &source_lang, &target_lang).await
        }
    };

    if let Err(err) = result {
        let _ = app.emit(
            "translate:chunk",
            TranslateChunkEvent {
                request_id,
                delta: String::new(),
                done: true,
                error: Some(err),
            },
        );
    }
}

async fn consume_openai_sse(
    app: &AppHandle,
    request_id: &str,
    response: reqwest::Response,
) -> Result<(), String> {
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("读取流失败: {e}"))?;
        buffer.push_str(&String::from_utf8_lossy(&bytes));

        while let Some(line_end) = buffer.find('\n') {
            let line = buffer[..line_end].trim().to_string();
            buffer.drain(..=line_end);

            if !line.starts_with("data:") {
                continue;
            }
            let data = line.trim_start_matches("data:").trim();
            if data == "[DONE]" {
                let _ = app.emit(
                    "translate:chunk",
                    TranslateChunkEvent {
                        request_id: request_id.to_string(),
                        delta: String::new(),
                        done: true,
                        error: None,
                    },
                );
                return Ok(());
            }

            if let Ok(parsed) = serde_json::from_str::<OpenAiStreamChunk>(data) {
                if let Some(delta) = parsed
                    .choices
                    .first()
                    .and_then(|c| c.delta.content.clone())
                {
                    if !delta.is_empty() {
                        let _ = app.emit(
                            "translate:chunk",
                            TranslateChunkEvent {
                                request_id: request_id.to_string(),
                                delta,
                                done: false,
                                error: None,
                            },
                        );
                    }
                }
            }
        }
    }

    let _ = app.emit(
        "translate:chunk",
        TranslateChunkEvent {
            request_id: request_id.to_string(),
            delta: String::new(),
            done: true,
            error: None,
        },
    );

    Ok(())
}

/// Dedicated HY-MT1.5-1.8B offline translation using the official prompt template (no system prompt).
async fn translate_local_hunyuan(
    app: &AppHandle,
    request_id: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let port = state.local_llm.ensure_running(app).await?;
    let endpoint = format!("http://127.0.0.1:{port}/v1/chat/completions");

    let involves_zh = source_lang.starts_with("zh")
        || target_lang.starts_with("zh")
        || source_lang == "auto";

    let user_prompt = if involves_zh {
        format!(
            "将以下文本翻译为{}，注意只需要输出翻译后的结果，不要额外解释：\n\n{}",
            target_lang_zh_name(target_lang),
            text
        )
    } else {
        format!(
            "Translate the following segment into {}, without additional explanation.\n\n{}",
            target_lang_en_name(target_lang),
            text
        )
    };

    let client = Client::new();
    let response = client
        .post(&endpoint)
        .json(&json!({
            "model": "HY-MT1.5-1.8B",
            "stream": true,
            "temperature": 0.7,
            "top_p": 0.6,
            "repeat_penalty": 1.05,
            "messages": [
                { "role": "user", "content": user_prompt }
            ]
        }))
        .send()
        .await
        .map_err(|e| format!("本地混元服务请求失败: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("本地混元服务返回错误 ({status}): {body}"));
    }

    consume_openai_sse(app, request_id, response).await
}

async fn translate_openai_stream(
    app: &AppHandle,
    provider: &ProviderConfig,
    request_id: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
) -> Result<(), String> {
    if provider.api_key.trim().is_empty() {
        return Err(format!("请先在设置中填写「{}」的 API Key", provider.name));
    }

    let endpoint = format!(
        "{}/chat/completions",
        provider.base_url.trim_end_matches('/')
    );

    let system_prompt = provider.system_prompt.clone().unwrap_or_else(|| {
        "You are SnapTrans, a precise and natural translator. Output only the translated text."
            .into()
    });

    let user_prompt = if source_lang == "auto" {
        format!("Translate the following text into {target_lang}:\n\n{text}")
    } else {
        format!("Translate the following text from {source_lang} into {target_lang}:\n\n{text}")
    };

    let client = Client::new();
    let response = client
        .post(&endpoint)
        .bearer_auth(provider.api_key.trim())
        .json(&json!({
            "model": provider.model,
            "stream": true,
            "temperature": 0.2,
            "messages": [
                { "role": "system", "content": system_prompt },
                { "role": "user", "content": user_prompt }
            ]
        }))
        .send()
        .await
        .map_err(|e| format!("请求失败: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("接口返回错误 ({status}): {body}"));
    }

    consume_openai_sse(app, request_id, response).await
}

async fn translate_deepl(
    app: &AppHandle,
    provider: &ProviderConfig,
    request_id: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
) -> Result<(), String> {
    if provider.api_key.trim().is_empty() {
        return Err(format!("请先在设置中填写「{}」的 API Key", provider.name));
    }

    let mapped_target = match target_lang {
        "zh-CN" | "zh-TW" => "ZH",
        other => other,
    };

    let mut payload = json!({
        "text": [text],
        "target_lang": mapped_target.to_uppercase(),
    });
    if source_lang != "auto" {
        payload["source_lang"] =
            json!(source_lang.split('-').next().unwrap_or(source_lang).to_uppercase());
    }

    let client = Client::new();
    let response = client
        .post(provider.base_url.trim())
        .header(
            "Authorization",
            format!("DeepL-Auth-Key {}", provider.api_key.trim()),
        )
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("DeepL 请求失败: {e}"))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("DeepL 返回错误 ({status}): {body}"));
    }

    let parsed: DeepLResponse = response
        .json()
        .await
        .map_err(|e| format!("解析 DeepL 响应失败: {e}"))?;

    let translated = parsed
        .translations
        .into_iter()
        .map(|t| t.text)
        .collect::<Vec<_>>()
        .join("\n");

    let _ = app.emit(
        "translate:chunk",
        TranslateChunkEvent {
            request_id: request_id.to_string(),
            delta: translated,
            done: true,
            error: None,
        },
    );

    Ok(())
}
