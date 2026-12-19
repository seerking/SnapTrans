use tauri::{AppHandle, Manager, State};

use super::AppState;
use crate::error::{AppError, AppResult};
use crate::local_llm::LocalLlmStatus;
use crate::logging;
use crate::ocr::{self, rapid::RapidOcrStatus};

/// Logs an engine install/start/delete outcome: event, status,
/// elapsed and (on failure) the error `code` only — never messages,
/// paths or keys.
fn log_engine_result<T>(
    event: &str,
    started: std::time::Instant,
    extra: &[(&str, &str)],
    result: &AppResult<T>,
) {
    let elapsed_ms = started.elapsed().as_millis().to_string();
    let mut fields: Vec<(&str, &str)> = vec![("elapsed_ms", elapsed_ms.as_str())];
    fields.extend_from_slice(extra);
    match result {
        Ok(_) => {
            fields.push(("status", "ok"));
            logging::info(event, &fields);
        }
        Err(err) => {
            fields.push(("status", "failed"));
            logging::log_app_error(event, err, &fields);
        }
    }
}

#[tauri::command]
pub async fn get_local_llm_status(app: AppHandle) -> AppResult<LocalLlmStatus> {
    tokio::task::spawn_blocking(move || app.state::<AppState>().local_llm.status(&app))
        .await
        .map_err(|e| AppError::internal(format!("查询混元状态异常: {e}")))?
}

#[tauri::command]
pub async fn install_local_hunyuan(
    app: AppHandle,
    state: State<'_, AppState>,
    mirror: String,
) -> AppResult<LocalLlmStatus> {
    let started = std::time::Instant::now();
    let result = state.local_llm.install_hunyuan(&app, &mirror).await;
    log_engine_result(
        "engine.hunyuan_install",
        started,
        &[("mirror", mirror.as_str())],
        &result,
    );
    result
}

#[tauri::command]
pub async fn start_local_hunyuan(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<LocalLlmStatus> {
    let started = std::time::Instant::now();
    let start_result = state.local_llm.ensure_running(&app).await;
    log_engine_result("engine.hunyuan_start", started, &[], &start_result);
    let _ = start_result?;
    tokio::task::spawn_blocking(move || app.state::<AppState>().local_llm.status(&app))
        .await
        .map_err(|e| AppError::internal(format!("查询混元状态异常: {e}")))?
}

#[tauri::command]
pub async fn stop_local_hunyuan(app: AppHandle) -> AppResult<LocalLlmStatus> {
    tokio::task::spawn_blocking(move || {
        let st = app.state::<AppState>();
        st.local_llm.stop();
        st.local_llm.status(&app)
    })
    .await
    .map_err(|e| AppError::internal(format!("停止混元服务异常: {e}")))?
}

#[tauri::command]
pub async fn delete_local_hunyuan_model(app: AppHandle) -> AppResult<LocalLlmStatus> {
    let started = std::time::Instant::now();
    let result =
        tokio::task::spawn_blocking(move || app.state::<AppState>().local_llm.delete_model(&app))
            .await
            .map_err(|e| AppError::internal(format!("删除混元模型异常: {e}")))?;
    log_engine_result("engine.hunyuan_delete_model", started, &[], &result);
    result
}

#[tauri::command]
pub async fn get_rapid_ocr_status(app: AppHandle) -> AppResult<RapidOcrStatus> {
    tokio::task::spawn_blocking(move || app.state::<AppState>().rapid_ocr.status(&app))
        .await
        .map_err(|e| AppError::internal(format!("查询 RapidOCR 状态异常: {e}")))?
}

#[tauri::command]
pub async fn install_rapid_ocr(
    app: AppHandle,
    state: State<'_, AppState>,
    mirror: String,
) -> AppResult<RapidOcrStatus> {
    let started = std::time::Instant::now();
    let result = state.rapid_ocr.install(&app, &mirror).await;
    log_engine_result(
        "engine.rapid_ocr_install",
        started,
        &[("mirror", mirror.as_str())],
        &result,
    );
    result
}

#[tauri::command]
pub async fn stop_rapid_ocr(app: AppHandle) -> AppResult<RapidOcrStatus> {
    tokio::task::spawn_blocking(move || {
        let st = app.state::<AppState>();
        st.rapid_ocr.stop();
        st.rapid_ocr.status(&app)
    })
    .await
    .map_err(|e| AppError::internal(format!("停止 RapidOCR 异常: {e}")))?
}

#[tauri::command]
pub async fn delete_rapid_ocr(app: AppHandle) -> AppResult<RapidOcrStatus> {
    let started = std::time::Instant::now();
    let result =
        tokio::task::spawn_blocking(move || app.state::<AppState>().rapid_ocr.delete(&app))
            .await
            .map_err(|e| AppError::internal(format!("删除 RapidOCR 异常: {e}")))?;
    log_engine_result("engine.rapid_ocr_delete", started, &[], &result);
    result
}

#[tauri::command]
pub async fn test_remote_ocr(
    state: State<'_, AppState>,
    base_url: String,
    mut api_key: String,
) -> AppResult<String> {
    if api_key.trim().is_empty() {
        if let Ok(guard) = state.config.lock() {
            if !guard.ocr_remote_key.trim().is_empty() {
                api_key = guard.ocr_remote_key.clone();
            }
        }
    }
    let started = std::time::Instant::now();
    let host = logging::endpoint_host(&base_url);
    let result = ocr::remote::test_connection(&base_url, &api_key).await;
    log_engine_result(
        "engine.remote_ocr_test",
        started,
        &[("host", host.as_str())],
        &result,
    );
    result
}
