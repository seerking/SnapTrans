use tauri::{AppHandle, State};

use super::AppState;
use crate::config::{ProviderConfig, QuickAction};
use crate::error::{AppError, AppResult};
use crate::providers;

#[tauri::command]
pub fn cancel_translation(state: State<'_, AppState>, request_id: Option<String>) {
    if let Ok(mut guard) = state.active_translation.lock() {
        let should_abort = match (&*guard, &request_id) {
            (Some((active_id, _)), Some(req_id)) => active_id == req_id,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if should_abort {
            if let Some((_, handle)) = guard.take() {
                handle.abort();
            }
        }
    }
}

#[tauri::command]
pub async fn translate_text_stream(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    text: String,
    source_lang: String,
    target_lang: String,
    provider_id: String,
) -> AppResult<()> {
    let provider = {
        let guard = state
            .config
            .lock()
            .map_err(|e| AppError::internal(format!("读取配置锁失败: {e}")))?;
        guard
            .providers
            .iter()
            .find(|p| p.id == provider_id)
            .cloned()
            .ok_or_else(|| format!("未找到翻译引擎: {provider_id}"))?
    };

    // Abort previous and register new task under a single lock acquisition so concurrent calls never leak orphans
    let mut guard = state
        .active_translation
        .lock()
        .map_err(|e| AppError::internal(format!("翻译任务锁异常: {e}")))?;
    if let Some((_, old_handle)) = guard.take() {
        old_handle.abort();
    }

    let req_id_clone = request_id.clone();
    let join_handle = tokio::spawn(async move {
        providers::translate_stream(app, provider, req_id_clone, text, source_lang, target_lang)
            .await;
    });
    *guard = Some((request_id, join_handle.abort_handle()));

    Ok(())
}

#[tauri::command]
pub async fn refine_translation_stream(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    source_text: String,
    previous_result: String,
    instruction: String,
    target_lang: String,
    provider_id: String,
) -> AppResult<()> {
    if instruction.trim().is_empty() {
        return Err(AppError::config("请输入精调或追问指令"));
    }
    let provider = {
        let guard = state
            .config
            .lock()
            .map_err(|e| AppError::internal(format!("读取配置锁失败: {e}")))?;
        guard
            .providers
            .iter()
            .find(|p| p.id == provider_id)
            .cloned()
            .ok_or_else(|| format!("未找到翻译引擎: {provider_id}"))?
    };

    let mut guard = state
        .active_translation
        .lock()
        .map_err(|e| AppError::internal(format!("翻译任务锁异常: {e}")))?;
    if let Some((_, old_handle)) = guard.take() {
        old_handle.abort();
    }

    let req_id_clone = request_id.clone();
    let join_handle = tokio::spawn(async move {
        providers::refine_stream(
            app,
            provider,
            req_id_clone,
            source_text,
            previous_result,
            instruction,
            target_lang,
        )
        .await;
    });
    *guard = Some((request_id, join_handle.abort_handle()));

    Ok(())
}

#[tauri::command]
pub async fn run_action_stream(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    text: String,
    action: QuickAction,
    target_lang: String,
    provider_id: String,
) -> AppResult<()> {
    let provider = {
        let guard = state
            .config
            .lock()
            .map_err(|e| AppError::internal(format!("读取配置锁失败: {e}")))?;
        guard
            .providers
            .iter()
            .find(|p| p.id == provider_id)
            .cloned()
            .ok_or_else(|| format!("未找到翻译引擎: {provider_id}"))?
    };

    let mut guard = state
        .active_translation
        .lock()
        .map_err(|e| AppError::internal(format!("翻译任务锁异常: {e}")))?;
    if let Some((_, old_handle)) = guard.take() {
        old_handle.abort();
    }

    let req_id_clone = request_id.clone();
    let join_handle = tokio::spawn(async move {
        providers::run_action_stream(app, provider, req_id_clone, text, action, target_lang).await;
    });
    *guard = Some((request_id, join_handle.abort_handle()));

    Ok(())
}

#[tauri::command]
pub async fn test_provider_connection(
    state: State<'_, AppState>,
    mut provider: ProviderConfig,
) -> AppResult<String> {
    if provider.api_key.trim().is_empty() && provider.has_api_key {
        if let Ok(guard) = state.config.lock() {
            if let Some(stored) = guard.providers.iter().find(|p| p.id == provider.id) {
                provider.api_key = stored.api_key.clone();
            }
        }
    }
    providers::test_connection(&provider).await
}
