use crate::commands::AppState;
use crate::error::{AppError, AppResult};
use serde_json::json;
use std::time::Duration;
use tauri::{AppHandle, Manager};

use super::common::{shared_local_client, truncate_snippet};
use super::prompts::{target_lang_en_name, target_lang_zh_name};
use super::sse::consume_openai_sse;

/// Dedicated HY-MT1.5-1.8B offline translation using the official prompt template (no system prompt).
pub(super) async fn translate_local_hunyuan(
    app: &AppHandle,
    request_id: &str,
    text: &str,
    source_lang: &str,
    target_lang: &str,
) -> AppResult<()> {
    let state = app.state::<AppState>();
    let _flight_guard = state.local_llm.begin_request();
    let port = state.local_llm.ensure_running(app).await?;
    let endpoint = format!("http://127.0.0.1:{port}/v1/chat/completions");

    let involves_zh =
        source_lang.starts_with("zh") || target_lang.starts_with("zh") || source_lang == "auto";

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
                "max_tokens": 2048,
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
    .map_err(|_| AppError::engine("本地混元服务响应超时（30秒）"))?
    .map_err(|e| AppError::engine(format!("本地混元服务请求失败: {e}")))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(AppError::engine(format!(
            "本地混元服务返回错误 ({status}): {}",
            truncate_snippet(&body, 512)
        )));
    }

    consume_openai_sse(app, request_id, response).await
}

pub(super) async fn refine_local_hunyuan(
    app: &AppHandle,
    request_id: &str,
    source_text: &str,
    previous_result: &str,
    instruction: &str,
    target_lang: &str,
) -> AppResult<()> {
    let state = app.state::<AppState>();
    let _flight_guard = state.local_llm.begin_request();
    let port = state.local_llm.ensure_running(app).await?;
    let endpoint = format!("http://127.0.0.1:{port}/v1/chat/completions");

    let user_prompt = format!(
        "原文：\n{}\n\n当前译文（{}）：\n{}\n\n请根据以下要求修改或补充上述译文，只输出结果，不要额外客套：\n{}",
        truncate_snippet(source_text, 4000),
        target_lang_zh_name(target_lang),
        truncate_snippet(previous_result, 4000),
        truncate_snippet(instruction.trim(), 600),
    );

    let response = tokio::time::timeout(
        Duration::from_secs(30),
        shared_local_client()
            .post(&endpoint)
            .json(&json!({
                "model": "HY-MT1.5-1.8B",
                "stream": true,
                "max_tokens": 2048,
                "temperature": 0.5,
                "top_p": 0.7,
                "repeat_penalty": 1.05,
                "messages": [
                    { "role": "user", "content": user_prompt }
                ]
            }))
            .send(),
    )
    .await
    .map_err(|_| AppError::engine("本地混元服务响应超时（30秒）"))?
    .map_err(|e| AppError::engine(format!("本地混元服务请求失败: {e}")))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(AppError::engine(format!(
            "本地混元服务返回错误 ({status}): {}",
            truncate_snippet(&body, 512)
        )));
    }

    consume_openai_sse(app, request_id, response).await
}
