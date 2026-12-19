use tauri::AppHandle;

use crate::error::AppResult;
use crate::updater::{self, UpdateInfo};

#[tauri::command]
pub async fn check_update(app: AppHandle) -> AppResult<UpdateInfo> {
    updater::check_for_update(&app).await
}

#[tauri::command]
pub async fn download_and_install_update(
    app: AppHandle,
    download_url: String,
    asset_name: String,
) -> AppResult<()> {
    updater::download_and_install(app, download_url, asset_name).await
}
