use crate::commands::AppState;
use crate::config::{ProviderConfig, ProviderKind};
use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;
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

pub fn shared_http_client() -> &'static Client {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        Client::builder()
            .user_agent(format!("SnapTrans/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| Client::new())
    })
}

/// Dedicated HTTP client with `.no_proxy()` for localhost requests (`llama-server`, Ollama, etc.),
/// preventing system proxies (e.g. Clash/V2Ray) from hijacking 127.0.0.1/localhost.
pub fn shared_local_client() -> &'static Client {
    static LOCAL_CLIENT: OnceLock<Client> = OnceLock::new();
    LOCAL_CLIENT.get_or_init(|| {
        Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .unwrap_or_else(|_| Client::new())
    })
}

fn is_local_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("http://[::1]")
        || lower.starts_with("https://127.0.0.1")
        || lower.starts_with("https://localhost")
}

fn client_for_url(url: &str) -> &'static Client {
    if is_local_url(url) {
        shared_local_client()
    } else {
        shared_http_client()
    }
}

fn emit_chunk(app: &AppHandle, event: TranslateChunkEvent) {
    let _ = app.emit_to("main", "translate:chunk", event);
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
        emit_chunk(
            &app,
            TranslateChunkEvent {
                request_id,
                delta: String::new(),
                done: true,
                error: Some(err),
            },
        );
    }
}

enum SseLineAction {
    Continue,
    Delta(String),
    Done,
}

fn parse_sse_line(raw_line: &str) -> Result<SseLineAction, String> {
    let line = raw_line.trim();
    if !line.starts_with("data:") {
        return Ok(SseLineAction::Continue);
    }
    let data = line.trim_start_matches("data:").trim();
    if data == "[DONE]" {
        return Ok(SseLineAction::Done);
    }

    if let Ok(parsed) = serde_json::from_str::<OpenAiStreamChunk>(data) {
        if let Some(delta) = parsed
            .choices
            .first()
            .and_then(|c| c.delta.content.clone())
        {
            if !delta.is_empty() {
                return Ok(SseLineAction::Delta(delta));
            }
        }
        return Ok(SseLineAction::Continue);
    }

    // Surface embedded error objects sent over HTTP 200 SSE streams
    if let Ok(val) = serde_json::from_str::<Value>(data) {
        if let Some(msg) = val
            .get("error")
            .and_then(|e| e.get("message").and_then(|m| m.as_str()).or_else(|| e.as_str()))
        {
            return Err(format!("服务端流式错误: {msg}"));
        }
    }

    Ok(SseLineAction::Continue)
}

/// Byte-buffered SSE line parser with ~35ms chunk batching targeted to `"main"` window:
/// splits on `b'\n'` before UTF-8 decoding so multibyte CJK/emoji characters spanning TCP
/// chunks are never corrupted, while preventing per-token IPC flooding.
async fn consume_openai_sse(
    app: &AppHandle,
    request_id: &str,
    response: reqwest::Response,
) -> Result<(), String> {
    let mut stream = response.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut pending_delta = String::new();
    let mut last_flush = std::time::Instant::now();
    let flush_interval = Duration::from_millis(35);

    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(45), stream.next())
        .await
        .map_err(|_| "流式读取超时（45秒无新数据）".to_string())?
    {
        let bytes = chunk.map_err(|e| format!("读取流失败: {e}"))?;
        buf.extend_from_slice(&bytes);

        while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            match parse_sse_line(&line)? {
                SseLineAction::Continue => {}
                SseLineAction::Delta(delta) => {
                    pending_delta.push_str(&delta);
                    if last_flush.elapsed() >= flush_interval {
                        emit_chunk(
                            app,
                            TranslateChunkEvent {
                                request_id: request_id.to_string(),
                                delta: std::mem::take(&mut pending_delta),
                                done: false,
                                error: None,
                            },
                        );
                        last_flush = std::time::Instant::now();
                    }
                }
                SseLineAction::Done => {
                    emit_chunk(
                        app,
                        TranslateChunkEvent {
                            request_id: request_id.to_string(),
                            delta: std::mem::take(&mut pending_delta),
                            done: true,
                            error: None,
                        },
                    );
                    return Ok(());
                }
            }
        }
    }

    // Flush any remaining trailing line without '\n'
    if !buf.is_empty() {
        let line = String::from_utf8_lossy(&buf);
        if let SseLineAction::Delta(delta) = parse_sse_line(&line)? {
            pending_delta.push_str(&delta);
        }
    }

    emit_chunk(
        app,
        TranslateChunkEvent {
            request_id: request_id.to_string(),
            delta: pending_delta,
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
    let _flight_guard = state.local_llm.begin_request();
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

    let response = tokio::time::timeout(
        Duration::from_secs(30),
        shared_local_client()
            .post(&endpoint)
            .json(&json!({
                "model": "HY-MT1.5-1.8B",
                "stream": true,
                "max_tokens": 1536,
                "temperature": 0.7,
                "top_p": 0.6,
                "repeat_penalty": 1.05,
                "messages": [
                    { "role": "user", "content": user_prompt }
                ]
            }))
            .send(),
    )
    .await
    .map_err(|_| "本地混元服务响应超时（30秒）".to_string())?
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

    let response = tokio::time::timeout(
        Duration::from_secs(30),
        client_for_url(&endpoint)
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
            .send(),
    )
    .await
    .map_err(|_| "翻译接口连接超时（30秒）".to_string())?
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

    let response = shared_http_client()
        .post(provider.base_url.trim())
        .timeout(Duration::from_secs(20))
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

/// Quick connectivity & credential check for OpenAI-compatible and DeepL providers.
pub async fn test_connection(provider: &ProviderConfig) -> Result<String, String> {
    let start = std::time::Instant::now();

    match provider.kind {
        ProviderKind::LocalHunyuan => Ok("本地混元模型无需联网测试".into()),
        ProviderKind::OpenaiCompatible => {
            if provider.api_key.trim().is_empty() {
                return Err("请先填写 API Key".into());
            }
            let endpoint = format!(
                "{}/chat/completions",
                provider.base_url.trim_end_matches('/')
            );
            let resp = client_for_url(&endpoint)
                .post(&endpoint)
                .timeout(Duration::from_secs(12))
                .bearer_auth(provider.api_key.trim())
                .json(&json!({
                    "model": provider.model,
                    "max_tokens": 4,
                    "temperature": 0.0,
                    "messages": [{ "role": "user", "content": "hi" }]
                }))
                .send()
                .await
                .map_err(|e| format!("连接失败: {e}"))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let snippet: String = body.chars().take(120).collect();
                return Err(format!("HTTP {status}: {snippet}"));
            }
            let ms = start.elapsed().as_millis();
            Ok(format!("连接正常 ({ms} ms)"))
        }
        ProviderKind::Deepl => {
            if provider.api_key.trim().is_empty() {
                return Err("请先填写 DeepL API Key".into());
            }
            let resp = shared_http_client()
                .post(provider.base_url.trim())
                .timeout(Duration::from_secs(12))
                .header(
                    "Authorization",
                    format!("DeepL-Auth-Key {}", provider.api_key.trim()),
                )
                .json(&json!({
                    "text": ["hello"],
                    "target_lang": "ZH"
                }))
                .send()
                .await
                .map_err(|e| format!("DeepL 连接失败: {e}"))?;

            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                let snippet: String = body.chars().take(120).collect();
                return Err(format!("HTTP {status}: {snippet}"));
            }
            let ms = start.elapsed().as_millis();
            Ok(format!("DeepL 连接正常 ({ms} ms)"))
        }
    }
}
