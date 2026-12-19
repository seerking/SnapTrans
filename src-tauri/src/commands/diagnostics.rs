use std::fs;
use std::time::SystemTime;
use tauri::{AppHandle, Manager, State};

use super::AppState;
use crate::config;
use crate::error::{AppError, AppResult};
use crate::logging;

/// Exports a plain-text diagnostics report to the user's Downloads
/// folder (falling back to the app-data dir) and returns its path.
///
/// The report contains the app version, OS/arch, engine status, a
/// secret-free configuration summary (see
/// [`config::diagnostics_summary`]) and the recent local log tail.
/// It never contains source text, translations, screenshots or API
/// keys; the assembled text is scrubbed once more before writing.
#[tauri::command]
pub async fn export_diagnostics(app: AppHandle, state: State<'_, AppState>) -> AppResult<String> {
    let summary = {
        let guard = state
            .config
            .lock()
            .map_err(|e| AppError::internal(format!("读取配置锁失败: {e}")))?;
        config::diagnostics_summary(&guard)
    };

    let app_for_status = app.clone();
    let (local_llm_status, rapid_ocr_status) = tokio::task::spawn_blocking(move || {
        let st = app_for_status.state::<AppState>();
        (
            st.local_llm.status(&app_for_status),
            st.rapid_ocr.status(&app_for_status),
        )
    })
    .await
    .map_err(|e| AppError::internal(format!("查询引擎状态异常: {e}")))?;

    let engine_status = format!(
        "local_hunyuan: {}\nrapid_ocr: {}",
        match &local_llm_status {
            Ok(s) => format!(
                "runtime_installed={} model_installed={} model_size_bytes={} server_running={} model_name={}",
                s.runtime_installed,
                s.model_installed,
                s.model_size_bytes,
                s.server_running,
                logging::scrub_value(&s.model_name)
            ),
            Err(e) => format!("status_error_code={}", e.code()),
        },
        match &rapid_ocr_status {
            Ok(s) => format!(
                "installed={} running={} dir_size_bytes={}",
                s.installed, s.running, s.dir_size_bytes
            ),
            Err(e) => format!("status_error_code={}", e.code()),
        }
    );

    let now = SystemTime::now();
    let report = format!(
        "SnapTrans 诊断报告\n\
         ==================\n\
         生成时间 (UTC): {}\n\
         版本: {}\n\
         操作系统: {} ({}, {})\n\
         \n\
         [引擎状态]\n\
         {}\n\
         \n\
         [配置摘要（已脱敏）]\n\
         {}\
         \n\
         [性能打点（仅耗时，毫秒）]\n\
         {}\n\
         \n\
         [最近日志（UTC，单文件上限 1 MiB，保留 5 个）]\n\
         {}\n",
        logging::format_timestamp(now),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::consts::FAMILY,
        engine_status,
        summary,
        crate::perf::summary(),
        {
            let tail = logging::recent_log_tail(64 * 1024);
            if tail.trim().is_empty() {
                "（暂无日志）".to_string()
            } else {
                tail
            }
        }
    );
    let report = logging::scrub_text(&report);

    let out_dir = app
        .path()
        .download_dir()
        .or_else(|_| app.path().app_data_dir())
        .map_err(|e| AppError::io(format!("无法获取导出目录: {e}")))?;
    fs::create_dir_all(&out_dir).map_err(|e| AppError::io(format!("创建导出目录失败: {e}")))?;
    let out_path = out_dir.join(format!(
        "snaptrans-diagnostics-{}.txt",
        logging::filename_timestamp(now)
    ));
    fs::write(&out_path, report).map_err(|e| AppError::io(format!("写入诊断报告失败: {e}")))?;

    // File name only: the full path contains the Windows user name.
    let file_name = out_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    logging::info("diagnostics.exported", &[("file", file_name.as_str())]);
    Ok(out_path.to_string_lossy().into_owned())
}
