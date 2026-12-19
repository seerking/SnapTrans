use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

use crate::commands::AppState;
use crate::download::{AtomicProgress, DownloadGuard};
use crate::error::{AppError, AppResult};
use crate::logging;

static UPDATE_DOWNLOAD_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub has_update: bool,
    pub current_version: String,
    pub latest_version: String,
    pub release_notes: String,
    pub release_url: String,
    pub download_url: Option<String>,
    pub asset_name: Option<String>,
    pub asset_size: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgressEvent {
    pub downloaded: u64,
    pub total: u64,
    pub percent: u8,
    pub status: String,
}

pub async fn check_for_update(app: &AppHandle) -> AppResult<UpdateInfo> {
    let started = std::time::Instant::now();
    let result = check_for_update_inner(app).await;
    let elapsed_ms = started.elapsed().as_millis().to_string();
    match &result {
        Ok(info) => logging::info(
            "updater.check_done",
            &[
                ("has_update", if info.has_update { "true" } else { "false" }),
                ("latest_version", info.latest_version.as_str()),
                ("elapsed_ms", elapsed_ms.as_str()),
            ],
        ),
        Err(err) => logging::log_app_error(
            "updater.check_failed",
            err,
            &[("elapsed_ms", elapsed_ms.as_str())],
        ),
    }
    result
}

async fn check_for_update_inner(app: &AppHandle) -> AppResult<UpdateInfo> {
    let current_version = env!("CARGO_PKG_VERSION").to_string();

    let updater = app
        .updater()
        .map_err(|e| AppError::engine(format!("初始化更新器失败: {e}")))?;

    let update = updater
        .check()
        .await
        .map_err(|e| AppError::network(format!("检查更新失败: {e}")))?;

    match update {
        Some(u) => {
            let latest_version = u.version.trim().trim_start_matches(['v', 'V']).to_string();
            let release_url = format!(
                "https://github.com/seerking/SnapTrans/releases/tag/v{}",
                latest_version
            );
            Ok(UpdateInfo {
                has_update: true,
                current_version,
                latest_version: latest_version.clone(),
                release_notes: u.body.clone().unwrap_or_default(),
                release_url,
                download_url: Some(u.download_url.to_string()),
                asset_name: Some(format!("SnapTrans-{}-setup.exe", latest_version)),
                asset_size: None,
            })
        }
        None => Ok(UpdateInfo {
            has_update: false,
            current_version: current_version.clone(),
            latest_version: current_version,
            release_notes: String::new(),
            release_url: "https://github.com/seerking/SnapTrans/releases/latest".to_string(),
            download_url: None,
            asset_name: None,
            asset_size: None,
        }),
    }
}

/// Holds the shared single-flight download guard for the update download
/// and additionally clears `AppState::updating` on drop. The plugin owns the
/// actual (signed) download+install, so the Range-resume downloader in
/// `crate::download` does not apply here; only the guard and the
/// percent-throttled progress accumulator are shared.
struct UpdateFlagGuard {
    app: AppHandle,
    _download_guard: DownloadGuard<'static>,
}
impl Drop for UpdateFlagGuard {
    fn drop(&mut self) {
        if let Some(state) = self.app.try_state::<AppState>() {
            state.updating.store(false, Ordering::SeqCst);
        }
    }
}

fn emit_update_error(app: &AppHandle) {
    let _ = app.emit(
        "update:progress",
        UpdateProgressEvent {
            downloaded: 0,
            total: 0,
            percent: 0,
            status: "error".into(),
        },
    );
}

pub async fn download_and_install(
    app: AppHandle,
    download_url: String,
    asset_name: String,
) -> AppResult<()> {
    // Asset name only; the download URL itself is not logged.
    logging::info("updater.install_start", &[("file", asset_name.as_str())]);
    let started = std::time::Instant::now();
    let result = download_and_install_inner(app, download_url, asset_name).await;
    let elapsed_ms = started.elapsed().as_millis().to_string();
    match &result {
        Ok(()) => logging::info(
            "updater.install_done",
            &[("elapsed_ms", elapsed_ms.as_str())],
        ),
        Err(err) => logging::log_app_error(
            "updater.install_failed",
            err,
            &[("elapsed_ms", elapsed_ms.as_str())],
        ),
    }
    result
}

async fn download_and_install_inner(
    app: AppHandle,
    _download_url: String,
    _asset_name: String,
) -> AppResult<()> {
    let download_guard = DownloadGuard::try_acquire(
        &UPDATE_DOWNLOAD_IN_PROGRESS,
        "更新正在下载中，请勿重复点击",
    )?;
    let _guard = UpdateFlagGuard {
        app: app.clone(),
        _download_guard: download_guard,
    };

    let updater = app
        .updater()
        .map_err(|e| {
            emit_update_error(&app);
            AppError::engine(format!("初始化更新器失败: {e}"))
        })?;

    let update = updater
        .check()
        .await
        .map_err(|e| {
            emit_update_error(&app);
            AppError::network(format!("检查更新失败: {e}"))
        })?
        .ok_or_else(|| {
            emit_update_error(&app);
            AppError::download("当前已是最新版本")
        })?;

    let _ = app.emit(
        "update:progress",
        UpdateProgressEvent {
            downloaded: 0,
            total: 0,
            percent: 0,
            status: "downloading".into(),
        },
    );

    let progress = AtomicProgress::new();
    let app_for_progress = app.clone();
    let app_for_finish = app.clone();

    update
        .download_and_install(
            move |chunk_length, content_length| {
                let total = content_length.unwrap_or(0);
                if let Some((downloaded, total, percent)) =
                    progress.add_chunk(chunk_length as u64, total)
                {
                    let _ = app_for_progress.emit(
                        "update:progress",
                        UpdateProgressEvent {
                            downloaded,
                            total,
                            percent,
                            status: "downloading".into(),
                        },
                    );
                }
            },
            move || {
                let _ = app_for_finish.emit(
                    "update:progress",
                    UpdateProgressEvent {
                        downloaded: 0,
                        total: 0,
                        percent: 100,
                        status: "installing".into(),
                    },
                );

                // Block new sidecar launches and stop running sidecars before installer overwrites files
                if let Some(state) = app_for_finish.try_state::<AppState>() {
                    state.updating.store(true, Ordering::SeqCst);
                    state.local_llm.stop();
                    state.rapid_ocr.stop();
                }
            },
        )
        .await
        .map_err(|e| {
            emit_update_error(&app);
            AppError::download(format!("下载并安装更新失败: {e}"))
        })?;

    // On Windows NSIS passive mode, tauri-plugin-updater hands off process
    // exit/relaunch to the installer; elsewhere restart explicitly.
    if cfg!(target_os = "windows") {
        Ok(())
    } else {
        app.restart()
    }
}
