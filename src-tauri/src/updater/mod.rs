use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::commands::AppState;
use crate::providers::shared_http_client;

const REPO_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/seerking/SnapTrans/releases/latest";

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

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    body: Option<String>,
    html_url: String,
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

fn parse_semver(raw: &str) -> (u64, u64, u64) {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean
        .split(['.', '-'])
        .filter_map(|p| p.parse::<u64>().ok());
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

fn is_allowed_release_url(url: &str) -> bool {
    url.starts_with("https://github.com/seerking/SnapTrans/releases/download/")
        || url.starts_with("https://objects.githubusercontent.com/")
        || url.starts_with("https://release-assets.githubusercontent.com/")
}

pub async fn check_for_update() -> Result<UpdateInfo, String> {
    let current_version = env!("CARGO_PKG_VERSION").to_string();

    let resp = shared_http_client()
        .get(REPO_LATEST_RELEASE_API)
        .timeout(Duration::from_secs(15))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("检查更新网络请求失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("GitHub Releases API 返回错误: {}", resp.status()));
    }

    let release: GitHubRelease = resp
        .json()
        .await
        .map_err(|e| format!("解析更新信息失败: {e}"))?;

    let latest_version = release
        .tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();

    let has_update = parse_semver(&latest_version) > parse_semver(&current_version);

    let chosen_asset = release
        .assets
        .iter()
        .find(|a| a.name.ends_with("-setup.exe") || a.name.ends_with(".exe"))
        .or_else(|| release.assets.iter().find(|a| a.name.ends_with(".msi")));

    Ok(UpdateInfo {
        has_update,
        current_version,
        latest_version,
        release_notes: release.body.unwrap_or_default(),
        release_url: release.html_url,
        download_url: chosen_asset.map(|a| a.browser_download_url.clone()),
        asset_name: chosen_asset.map(|a| a.name.clone()),
        asset_size: chosen_asset.map(|a| a.size),
    })
}

struct UpdateFlagGuard;
impl Drop for UpdateFlagGuard {
    fn drop(&mut self) {
        UPDATE_DOWNLOAD_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

pub async fn download_and_install(
    app: AppHandle,
    download_url: String,
    asset_name: String,
) -> Result<(), String> {
    if !is_allowed_release_url(&download_url) {
        return Err("拒绝下载非官方 Release 域名安装包".into());
    }

    if UPDATE_DOWNLOAD_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("更新正在下载中，请勿重复点击".into());
    }
    let _guard = UpdateFlagGuard;

    let _ = app.emit(
        "update:progress",
        UpdateProgressEvent {
            downloaded: 0,
            total: 0,
            percent: 0,
            status: "downloading".into(),
        },
    );

    let resp = match shared_http_client().get(&download_url).send().await {
        Ok(r) if r.status().is_success() => r,
        _ => {
            let proxied = format!("https://gh-proxy.com/{download_url}");
            let r = shared_http_client()
                .get(&proxied)
                .send()
                .await
                .map_err(|e| format!("下载安装包失败（直连与国内加速均失败）: {e}"))?;
            if !r.status().is_success() {
                return Err(format!("下载返回错误状态码: {}", r.status()));
            }
            r
        }
    };

    let total = resp.content_length().unwrap_or(0);
    let safe_name = asset_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_' || *c == '-')
        .collect::<String>();
    let final_name = if safe_name.is_empty() {
        "SnapTrans-update-setup.exe".to_string()
    } else {
        safe_name
    };

    let target_path = std::env::temp_dir().join(&final_name);
    let part_path = target_path.with_extension("part");

    let file = tokio::fs::File::create(&part_path)
        .await
        .map_err(|e| format!("创建临时安装文件失败: {e}"))?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);

    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_percent: u8 = 0;

    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), stream.next())
        .await
        .map_err(|_| "下载安装包超时".to_string())?
    {
        let bytes = chunk.map_err(|e| format!("读取下载流失败: {e}"))?;
        writer
            .write_all(&bytes)
            .await
            .map_err(|e| format!("写入安装包失败: {e}"))?;
        downloaded += bytes.len() as u64;

        let percent = if total > 0 {
            ((downloaded * 100) / total).min(100) as u8
        } else {
            0
        };

        if percent != last_percent || (total > 0 && downloaded == total) {
            last_percent = percent;
            let _ = app.emit(
                "update:progress",
                UpdateProgressEvent {
                    downloaded,
                    total,
                    percent,
                    status: "downloading".into(),
                },
            );
        }
    }

    writer
        .flush()
        .await
        .map_err(|e| format!("刷新文件失败: {e}"))?;
    drop(writer);

    if total > 0 && downloaded != total {
        let _ = std::fs::remove_file(&part_path);
        return Err(format!("安装包下载不完整（{downloaded}/{total} 字节），已取消安装"));
    }

    if target_path.exists() {
        let _ = std::fs::remove_file(&target_path);
    }
    std::fs::rename(&part_path, &target_path)
        .map_err(|e| format!("准备安装包失败: {e}"))?;

    let _ = app.emit(
        "update:progress",
        UpdateProgressEvent {
            downloaded,
            total,
            percent: 100,
            status: "installing".into(),
        },
    );

    // Explicitly stop local sidecar processes before exiting for installer
    if let Some(state) = app.try_state::<AppState>() {
        state.local_llm.stop();
        state.rapid_ocr.stop();
    }

    #[cfg(target_os = "windows")]
    {
        use std::process::Command;
        if target_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("msi"))
            .unwrap_or(false)
        {
            Command::new("msiexec")
                .args(["/i", &target_path.to_string_lossy()])
                .spawn()
                .map_err(|e| format!("启动 MSI 安装程序失败: {e}"))?;
        } else {
            Command::new(&target_path)
                .spawn()
                .map_err(|e| format!("启动安装程序失败: {e}"))?;
        }
        app.exit(0);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_path;
        return Err("自动安装仅支持 Windows 平台".into());
    }

    #[allow(unreachable_code)]
    Ok(())
}
