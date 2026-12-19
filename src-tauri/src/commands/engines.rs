use tauri::{AppHandle, Manager, State};

use super::AppState;
use crate::error::{AppError, AppResult};
use crate::local_llm::LocalLlmStatus;
use crate::ocr::{self, rapid::RapidOcrStatus};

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
    state.local_llm.install_hunyuan(&app, &mirror).await
}

#[tauri::command]
pub async fn start_local_hunyuan(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<LocalLlmStatus> {
    let _ = state.local_llm.ensure_running(&app).await?;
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
    tokio::task::spawn_blocking(move || app.state::<AppState>().local_llm.delete_model(&app))
        .await
        .map_err(|e| AppError::internal(format!("删除混元模型异常: {e}")))?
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
    state.rapid_ocr.install(&app, &mirror).await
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
    tokio::task::spawn_blocking(move || app.state::<AppState>().rapid_ocr.delete(&app))
        .await
        .map_err(|e| AppError::internal(format!("删除 RapidOCR 异常: {e}")))?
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
    ocr::remote::test_connection(&base_url, &api_key).await
}
