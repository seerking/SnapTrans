use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use tauri::AppHandle;

use crate::error::{AppError, AppResult};

use super::common::{emit_chunk, truncate_snippet};
use super::types::TranslateChunkEvent;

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

#[derive(Debug, PartialEq)]
enum SseLineAction {
    Continue,
    Delta(String),
    Done,
}

fn parse_sse_line(raw_line: &str) -> AppResult<SseLineAction> {
    let line = raw_line.trim();
    if !line.starts_with("data:") {
        return Ok(SseLineAction::Continue);
    }
    let data = line.trim_start_matches("data:").trim();
    if data == "[DONE]" {
        return Ok(SseLineAction::Done);
    }

    if let Ok(parsed) = serde_json::from_str::<OpenAiStreamChunk>(data) {
        if let Some(delta) = parsed.choices.first().and_then(|c| c.delta.content.clone()) {
            if !delta.is_empty() {
                return Ok(SseLineAction::Delta(delta));
            }
        }
        return Ok(SseLineAction::Continue);
    }

    // Surface embedded error objects sent over HTTP 200 SSE streams
    if let Ok(val) = serde_json::from_str::<Value>(data) {
        if let Some(msg) = val.get("error").and_then(|e| {
            e.get("message")
                .and_then(|m| m.as_str())
                .or_else(|| e.as_str())
        }) {
            let message = format!("服务端流式错误: {}", truncate_snippet(msg, 300));
            let lower = msg.to_ascii_lowercase();
            return Err(
                if lower.contains("api key")
                    || lower.contains("unauthorized")
                    || lower.contains("401")
                    || lower.contains("403")
                {
                    AppError::auth(message)
                } else {
                    AppError::engine(message)
                },
            );
        }
    }

    Ok(SseLineAction::Continue)
}

const MAX_SSE_LINE_BYTES: usize = 1024 * 1024; // 1 MiB safety cap per incomplete line

/// Byte-buffered O(N) SSE line parser with ~35ms chunk batching targeted to `"main"` window:
/// splits on `b'\n'` before UTF-8 decoding so multibyte CJK/emoji characters spanning TCP
/// chunks are never corrupted, while preventing per-token IPC flooding and unbounded OOM.
pub(super) async fn consume_openai_sse(
    app: &AppHandle,
    request_id: &str,
    response: reqwest::Response,
) -> AppResult<()> {
    let mut stream = response.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(4096);
    let mut pending_delta = String::new();
    let mut last_flush = std::time::Instant::now();
    let flush_interval = Duration::from_millis(35);

    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(45), stream.next())
        .await
        .map_err(|_| AppError::network("流式读取超时（45秒无新数据）"))?
    {
        let bytes = chunk.map_err(|e| AppError::network(format!("读取流失败: {e}")))?;
        buf.extend_from_slice(&bytes);

        let mut cursor = 0usize;
        while let Some(rel_pos) = buf[cursor..].iter().position(|&b| b == b'\n') {
            let line_slice = &buf[cursor..cursor + rel_pos];
            cursor += rel_pos + 1;
            let line = String::from_utf8_lossy(line_slice);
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
        if cursor > 0 {
            buf.drain(..cursor);
        }
        if buf.len() > MAX_SSE_LINE_BYTES {
            return Err(AppError::engine(
                "服务端返回了异常超长的非 SSE 响应行，已中止读取",
            ));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_parses_normal_delta() {
        let line = r#"data: {"choices":[{"delta":{"content":"你好"}}]}"#;
        assert_eq!(
            parse_sse_line(line).unwrap(),
            SseLineAction::Delta("你好".to_string())
        );
    }

    #[test]
    fn sse_done_marker() {
        assert_eq!(parse_sse_line("data: [DONE]").unwrap(), SseLineAction::Done);
        assert_eq!(parse_sse_line("data:[DONE] ").unwrap(), SseLineAction::Done);
    }

    #[test]
    fn sse_ignores_non_data_lines() {
        for line in ["", ": keep-alive", "event: ping", "id: 42"] {
            assert_eq!(parse_sse_line(line).unwrap(), SseLineAction::Continue);
        }
    }

    #[test]
    fn sse_empty_or_missing_delta_continues() {
        for line in [
            r#"data: {"choices":[{"delta":{"content":""}}]}"#,
            r#"data: {"choices":[{"delta":{}}]}"#,
            r#"data: {"choices":[]}"#,
        ] {
            assert_eq!(parse_sse_line(line).unwrap(), SseLineAction::Continue);
        }
    }

    #[test]
    fn sse_embedded_error_object() {
        let err =
            parse_sse_line(r#"data: {"error":{"message":"rate limited","code":429}}"#).unwrap_err();
        assert!(err.message().contains("rate limited"), "{err}");
    }

    #[test]
    fn sse_embedded_error_string() {
        let err = parse_sse_line(r#"data: {"error":"invalid api key"}"#).unwrap_err();
        assert!(err.message().contains("invalid api key"), "{err}");
        assert_eq!(err.code(), "auth");
    }

    #[test]
    fn sse_malformed_json_does_not_error() {
        for line in ["data: {not json", "data: ", "data: null", "data: 123"] {
            assert_eq!(parse_sse_line(line).unwrap(), SseLineAction::Continue);
        }
    }
}
