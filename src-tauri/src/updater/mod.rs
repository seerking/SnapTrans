use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

use crate::commands::AppState;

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

pub async fn check_for_update(app: &AppHandle) -> Result<UpdateInfo, String> {
    let current_version = env!("CARGO_PKG_VERSION").to_string();

    let updater = app
        .updater()
        .map_err(|e| format!("初始化更新器失败: {e}"))?;

    let update = updater
        .check()
        .await
        .map_err(|e| format!("检查更新失败: {e}"))?;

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

struct UpdateFlagGuard {
    app: AppHandle,
}
impl Drop for UpdateFlagGuard {
    fn drop(&mut self) {
        UPDATE_DOWNLOAD_IN_PROGRESS.store(false, Ordering::SeqCst);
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
    _download_url: String,
    _asset_name: String,
) -> Result<(), String> {
    if UPDATE_DOWNLOAD_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("更新正在下载中，请勿重复点击".into());
    }
    let _guard = UpdateFlagGuard { app: app.clone() };

    let updater = app
        .updater()
        .map_err(|e| {
            emit_update_error(&app);
            format!("初始化更新器失败: {e}")
        })?;

    let update = updater
        .check()
        .await
        .map_err(|e| {
            emit_update_error(&app);
            format!("检查更新失败: {e}")
        })?
        .ok_or_else(|| {
            emit_update_error(&app);
            "当前已是最新版本".to_string()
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

    let downloaded_acc = AtomicU64::new(0);
    let last_percent = AtomicU8::new(0);
    let app_for_progress = app.clone();
    let app_for_finish = app.clone();

    update
        .download_and_install(
            move |chunk_length, content_length| {
                let downloaded = downloaded_acc
                    .fetch_add(chunk_length as u64, Ordering::SeqCst)
                    + chunk_length as u64;
                let total = content_length.unwrap_or(0);
                let percent = if total > 0 {
                    ((downloaded * 100) / total).min(100) as u8
                } else {
                    0
                };
                let prev = last_percent.load(Ordering::SeqCst);
                if percent != prev || (total > 0 && downloaded == total) {
                    last_percent.store(percent, Ordering::SeqCst);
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
            format!("下载并安装更新失败: {e}")
        })?;

    // On Windows NSIS passive mode, tauri-plugin-updater hands off process exit/relaunch to the installer
    #[cfg(not(target_os = "windows"))]
    app.restart();

    #[cfg(target_os = "windows")]
    Ok(())
}
