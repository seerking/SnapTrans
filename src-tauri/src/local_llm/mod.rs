use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

const MODEL_FILENAME: &str = "HY-MT1.5-1.8B-Q4_K_M.gguf";
const MODEL_URL_HF_MIRROR: &str =
    "https://hf-mirror.com/tencent/HY-MT1.5-1.8B-GGUF/resolve/main/HY-MT1.5-1.8B-Q4_K_M.gguf";
const MODEL_URL_HUGGINGFACE: &str =
    "https://huggingface.co/tencent/HY-MT1.5-1.8B-GGUF/resolve/main/HY-MT1.5-1.8B-Q4_K_M.gguf";
const LLAMA_CPP_RELEASES_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=10";

pub struct LocalLlmManager {
    process: Mutex<Option<RunningServer>>,
}

struct RunningServer {
    child: Child,
    port: u16,
}

impl Default for LocalLlmManager {
    fn default() -> Self {
        Self {
            process: Mutex::new(None),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmStatus {
    pub runtime_installed: bool,
    pub model_installed: bool,
    pub model_size_bytes: u64,
    pub server_running: bool,
    pub server_port: Option<u16>,
    pub model_name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalLlmProgressEvent {
    pub stage: String,
    pub downloaded: u64,
    pub total: u64,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseItem {
    assets: Vec<GitHubReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseAsset {
    name: String,
    browser_download_url: String,
}

fn runtime_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("无法获取应用数据目录: {e}"))?
        .join("runtime");
    fs::create_dir_all(&dir).map_err(|e| format!("创建 runtime 目录失败: {e}"))?;
    Ok(dir)
}

fn models_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("无法获取应用数据目录: {e}"))?
        .join("models");
    fs::create_dir_all(&dir).map_err(|e| format!("创建 models 目录失败: {e}"))?;
    Ok(dir)
}

fn server_exe_path(app: &AppHandle) -> Result<PathBuf, String> {
    #[cfg(target_os = "windows")]
    let exe_name = "llama-server.exe";
    #[cfg(not(target_os = "windows"))]
    let exe_name = "llama-server";

    Ok(runtime_dir(app)?.join(exe_name))
}

fn model_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(models_dir(app)?.join(MODEL_FILENAME))
}

fn emit_progress(app: &AppHandle, stage: &str, downloaded: u64, total: u64, message: &str) {
    let percent = if total > 0 {
        ((downloaded * 100) / total).min(100) as u8
    } else {
        0
    };
    let _ = app.emit(
        "local_llm:progress",
        LocalLlmProgressEvent {
            stage: stage.into(),
            downloaded,
            total,
            percent,
            message: message.into(),
        },
    );
}

async fn download_file_with_progress(
    app: &AppHandle,
    client: &Client,
    url: &str,
    dest_path: &Path,
    stage: &str,
    label: &str,
) -> Result<(), String> {
    let part_path = dest_path.with_extension("part");

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("下载 {label} 失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("下载 {label} 返回错误状态码: {}", resp.status()));
    }

    let total = resp.content_length().unwrap_or(0);
    emit_progress(app, stage, 0, total, &format!("正在下载 {label}..."));

    let mut file =
        File::create(&part_path).map_err(|e| format!("创建临时文件失败: {e}"))?;
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = 0;
    let mut last_percent: u8 = 0;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("读取 {label} 数据流失败: {e}"))?;
        file.write_all(&bytes)
            .map_err(|e| format!("写入 {label} 失败: {e}"))?;
        downloaded += bytes.len() as u64;

        let percent = if total > 0 {
            ((downloaded * 100) / total).min(100) as u8
        } else {
            0
        };

        if percent != last_percent || downloaded == total {
            last_percent = percent;
            emit_progress(app, stage, downloaded, total, &format!("正在下载 {label}..."));
        }
    }

    file.flush().map_err(|e| format!("刷新文件失败: {e}"))?;
    drop(file);

    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    fs::rename(&part_path, dest_path).map_err(|e| format!("保存 {label} 失败: {e}"))?;
    Ok(())
}

fn extract_llama_runtime(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("打开压缩包失败: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("解析 llama.cpp 压缩包失败: {e}"))?;

    let mut found_server = false;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩包条目失败: {e}"))?;
        if entry.is_dir() {
            continue;
        }
        let Some(fname) = Path::new(entry.name())
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
        else {
            continue;
        };

        let lower = fname.to_ascii_lowercase();
        if lower == "llama-server.exe" || lower == "llama-server" || lower.ends_with(".dll") {
            let out_path = dest_dir.join(&fname);
            let mut out_file =
                File::create(&out_path).map_err(|e| format!("解压 {fname} 失败: {e}"))?;
            io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("写入 {fname} 失败: {e}"))?;
            if lower.starts_with("llama-server") {
                found_server = true;
            }
        }
    }

    if !found_server {
        return Err("压缩包中未找到 llama-server 可执行文件".into());
    }
    Ok(())
}

async fn find_llama_windows_cpu_zip(client: &Client) -> Result<String, String> {
    let releases: Vec<GitHubReleaseItem> = client
        .get(LLAMA_CPP_RELEASES_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("查询 llama.cpp 发布列表失败: {e}"))?
        .json()
        .await
        .map_err(|e| format!("解析 llama.cpp 发布列表失败: {e}"))?;

    for rel in releases {
        if let Some(asset) = rel
            .assets
            .into_iter()
            .find(|a| a.name.ends_with("bin-win-cpu-x64.zip"))
        {
            return Ok(asset.browser_download_url);
        }
    }

    Err("未在 llama.cpp Releases 中找到 Windows x64 CPU 推理引擎包".into())
}

impl LocalLlmManager {
    pub fn status(&self, app: &AppHandle) -> Result<LocalLlmStatus, String> {
        let exe_ok = server_exe_path(app)?.exists();
        let model_path = model_file_path(app)?;
        let model_meta = fs::metadata(&model_path).ok();
        let model_ok = model_meta.as_ref().map(|m| m.len() > 10_000_000).unwrap_or(false);
        let model_size_bytes = model_meta.map(|m| m.len()).unwrap_or(0);

        let mut guard = self
            .process
            .lock()
            .map_err(|e| format!("读取本地推理进程锁失败: {e}"))?;

        let mut server_running = false;
        let mut server_port = None;

        if let Some(srv) = guard.as_mut() {
            match srv.child.try_wait() {
                Ok(None) => {
                    server_running = true;
                    server_port = Some(srv.port);
                }
                _ => {
                    *guard = None;
                }
            }
        }

        Ok(LocalLlmStatus {
            runtime_installed: exe_ok,
            model_installed: model_ok,
            model_size_bytes,
            server_running,
            server_port,
            model_name: MODEL_FILENAME.to_string(),
        })
    }

    pub fn stop(&self) {
        if let Ok(mut guard) = self.process.lock() {
            if let Some(mut srv) = guard.take() {
                let _ = srv.child.kill();
                let _ = srv.child.wait();
            }
        }
    }

    pub async fn install_hunyuan(&self, app: &AppHandle, mirror: &str) -> Result<LocalLlmStatus, String> {
        let client = Client::builder()
            .user_agent(format!("SnapTrans/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| format!("初始化 HTTP 客户端失败: {e}"))?;

        let exe_path = server_exe_path(app)?;
        if !exe_path.exists() {
            emit_progress(app, "runtime", 0, 0, "正在获取 llama.cpp 推理引擎地址...");
            let zip_url = find_llama_windows_cpu_zip(&client).await?;
            let zip_path = runtime_dir(app)?.join("llama-win-cpu-x64.zip");
            download_file_with_progress(
                app,
                &client,
                &zip_url,
                &zip_path,
                "runtime",
                "llama.cpp 推理引擎",
            )
            .await?;

            emit_progress(app, "extracting", 100, 100, "正在解压推理引擎...");
            let rdir = runtime_dir(app)?;
            let zpath = zip_path.clone();
            tokio::task::spawn_blocking(move || extract_llama_runtime(&zpath, &rdir))
                .await
                .map_err(|e| format!("解压线程异常: {e}"))??;
            let _ = fs::remove_file(&zip_path);
        }

        let model_path = model_file_path(app)?;
        let model_ready = fs::metadata(&model_path)
            .map(|m| m.len() > 10_000_000)
            .unwrap_or(false);

        if !model_ready {
            let model_url = match mirror {
                "huggingface" => MODEL_URL_HUGGINGFACE,
                _ => MODEL_URL_HF_MIRROR,
            };
            download_file_with_progress(
                app,
                &client,
                model_url,
                &model_path,
                "model",
                "混元 HY-MT1.5-1.8B (Q4_K_M)",
            )
            .await?;
        }

        emit_progress(app, "done", 100, 100, "离线模型准备就绪");
        self.status(app)
    }

    pub fn delete_model(&self, app: &AppHandle) -> Result<LocalLlmStatus, String> {
        self.stop();
        let model_path = model_file_path(app)?;
        if model_path.exists() {
            fs::remove_file(&model_path).map_err(|e| format!("删除模型文件失败: {e}"))?;
        }
        let part_path = model_path.with_extension("part");
        if part_path.exists() {
            let _ = fs::remove_file(part_path);
        }
        self.status(app)
    }

    /// Ensures the local `llama-server` process is running and healthy, returning its localhost port.
    pub async fn ensure_running(&self, app: &AppHandle) -> Result<u16, String> {
        {
            let mut guard = self
                .process
                .lock()
                .map_err(|e| format!("读取本地推理进程锁失败: {e}"))?;
            if let Some(srv) = guard.as_mut() {
                if matches!(srv.child.try_wait(), Ok(None)) {
                    return Ok(srv.port);
                }
                *guard = None;
            }
        }

        let exe = server_exe_path(app)?;
        let model = model_file_path(app)?;
        if !exe.exists() || !model.exists() {
            return Err("尚未安装混元离线模型，请先在「设置 → 混元离线模型」一键下载".into());
        }

        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .map_err(|e| format!("分配本地空闲端口失败: {e}"))?;

        let mut cmd = Command::new(&exe);
        cmd.args([
            "-m",
            &model.to_string_lossy(),
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "-c",
            "2048",
            "--no-webui",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("启动本地 llama-server 失败: {e}"))?;

        {
            let mut guard = self
                .process
                .lock()
                .map_err(|e| format!("写入本地推理进程锁失败: {e}"))?;
            *guard = Some(RunningServer { child, port });
        }

        // Wait for llama-server /health to report ready (max 25s)
        let client = Client::new();
        let health_url = format!("http://127.0.0.1:{port}/health");
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Ok(resp) = client.get(&health_url).send().await {
                if resp.status().is_success() {
                    return Ok(port);
                }
            }
        }

        self.stop();
        Err("本地混元推理服务启动超时，请检查内存是否充足".into())
    }
}
