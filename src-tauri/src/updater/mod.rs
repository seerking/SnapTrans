use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::io::Write;
use tauri::{AppHandle, Emitter};

const REPO_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/seerking/SnapTrans/releases/latest";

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

pub async fn check_for_update() -> Result<UpdateInfo, String> {
    let current_version = env!("CARGO_PKG_VERSION").to_string();

    let client = Client::builder()
        .user_agent(format!("SnapTrans/{current_version}"))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败: {e}"))?;

    let resp = client
        .get(REPO_LATEST_RELEASE_API)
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

    // Prefer NSIS .exe setup installer, fallback to .msi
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

pub async fn download_and_install(
    app: AppHandle,
    download_url: String,
    asset_name: String,
) -> Result<(), String> {
    let client = Client::builder()
        .user_agent(format!("SnapTrans/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("初始化下载客户端失败: {e}"))?;

    let _ = app.emit(
        "update:progress",
        UpdateProgressEvent {
            downloaded: 0,
            total: 0,
            percent: 0,
            status: "downloading".into(),
        },
    );

    let resp = client
        .get(&download_url)
        .send()
        .await
        .map_err(|e| format!("下载安装包失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("下载返回错误状态码: {}", resp.status()));
    }

    let total = resp.content_length().unwrap_or(0);
    let safe_name = asset_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '_' || *c == '-')
        .collect::<String>();
    let target_path = std::env::temp_dir().join(if safe_name.is_empty() {
        "SnapTrans-update-setup.exe".to_string()
    } else {
        safe_name
    });

    let mut file = std::fs::File::create(&target_path)
        .map_err(|e| format!("创建临时安装文件失败: {e}"))?;

    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_percent: u8 = 0;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("读取下载流失败: {e}"))?;
        file.write_all(&bytes)
            .map_err(|e| format!("写入安装包失败: {e}"))?;
        downloaded += bytes.len() as u64;

        let percent = if total > 0 {
            ((downloaded * 100) / total).min(100) as u8
        } else {
            0
        };

        if percent != last_percent || downloaded == total {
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

    file.flush().map_err(|e| format!("刷新文件失败: {e}"))?;
    drop(file);

    let _ = app.emit(
        "update:progress",
        UpdateProgressEvent {
            downloaded,
            total,
            percent: 100,
            status: "installing".into(),
        },
    );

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
