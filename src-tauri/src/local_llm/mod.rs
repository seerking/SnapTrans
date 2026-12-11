use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::providers::{shared_http_client, shared_local_client};

const MODEL_FILENAME: &str = "HY-MT1.5-1.8B-Q4_K_M.gguf";
const MODEL_MIN_VALID_BYTES: u64 = 500_000_000;
const MODEL_URL_HF_MIRROR: &str =
    "https://hf-mirror.com/tencent/HY-MT1.5-1.8B-GGUF/resolve/main/HY-MT1.5-1.8B-Q4_K_M.gguf";
const MODEL_URL_HUGGINGFACE: &str =
    "https://huggingface.co/tencent/HY-MT1.5-1.8B-GGUF/resolve/main/HY-MT1.5-1.8B-Q4_K_M.gguf";
const LLAMA_CPP_RELEASES_API: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=10";
const IDLE_SHUTDOWN_MS: u64 = 10 * 60 * 1000; // 10 minutes

pub struct LocalLlmManager {
    process: Mutex<Option<RunningServer>>,
    start_mutex: tokio::sync::Mutex<()>,
    download_in_progress: AtomicBool,
    in_flight: AtomicUsize,
    last_used_ms: AtomicU64,
}

struct RunningServer {
    child: Child,
    port: u16,
    ready: bool,
    #[cfg(target_os = "windows")]
    _job: Option<WinJobGuard>,
}

#[cfg(target_os = "windows")]
struct WinJobGuard(windows::Win32::Foundation::HANDLE);

#[cfg(target_os = "windows")]
unsafe impl Send for WinJobGuard {}
#[cfg(target_os = "windows")]
unsafe impl Sync for WinJobGuard {}

#[cfg(target_os = "windows")]
impl Drop for WinJobGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(target_os = "windows")]
fn attach_kill_on_close_job(child: &Child) -> Option<WinJobGuard> {
    use std::mem::size_of;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    unsafe {
        let job = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .is_err()
        {
            let _ = windows::Win32::Foundation::CloseHandle(job);
            return None;
        }

        let proc_handle = HANDLE(child.as_raw_handle());
        if AssignProcessToJobObject(job, proc_handle).is_err() {
            let _ = windows::Win32::Foundation::CloseHandle(job);
            return None;
        }

        Some(WinJobGuard(job))
    }
}

pub struct InFlightGuard<'a>(&'a LocalLlmManager);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.0.touch_used();
    }
}

impl Default for LocalLlmManager {
    fn default() -> Self {
        Self {
            process: Mutex::new(None),
            start_mutex: tokio::sync::Mutex::new(()),
            download_in_progress: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            last_used_ms: AtomicU64::new(0),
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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

fn is_valid_gguf(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() < MODEL_MIN_VALID_BYTES {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && &magic == b"GGUF"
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

/// Async streaming downloader with HTTP Range resume support, URL-change reset,
/// HTML error-page rejection, and strict byte-length verification.
async fn download_file_with_resume(
    app: &AppHandle,
    client: &Client,
    url: &str,
    dest_path: &Path,
    stage: &str,
    label: &str,
) -> Result<(), String> {
    let part_path = dest_path.with_extension("part");
    let url_meta_path = dest_path.with_extension("part.url");

    // Reset partial file whenever URL/mirror changes to prevent concatenating mismatched bytes
    let prev_url = fs::read_to_string(&url_meta_path).unwrap_or_default();
    if prev_url.trim() != url {
        let _ = fs::remove_file(&part_path);
        let _ = fs::write(&url_meta_path, url);
    }

    let mut existing_len = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);

    let mut req = client.get(url);
    if existing_len > 0 {
        req = req.header("Range", format!("bytes={existing_len}-"));
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| format!("下载 {label} 失败: {e}"))?;

    if resp.status().as_u16() == 416 && existing_len > 0 {
        let _ = fs::remove_file(&part_path);
        existing_len = 0;
        resp = client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("重下 {label} 失败: {e}"))?;
    }

    let status = resp.status();
    if !status.is_success() && status.as_u16() != 206 {
        return Err(format!("下载 {label} 返回错误状态码: {status}"));
    }
    if let Some(ct) = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        if ct.to_ascii_lowercase().contains("text/html") {
            let _ = fs::remove_file(&part_path);
            let _ = fs::remove_file(&url_meta_path);
            return Err(format!("下载 {label} 返回了 HTML 错误页面，请切换下载源重试"));
        }
    }

    let resuming = status.as_u16() == 206 && existing_len > 0;
    let remaining = resp.content_length().unwrap_or(0);
    let total = if remaining > 0 {
        if resuming {
            existing_len + remaining
        } else {
            remaining
        }
    } else {
        0
    };

    let file = if resuming {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(&part_path)
            .await
            .map_err(|e| format!("打开断点续传文件失败: {e}"))?
    } else {
        tokio::fs::File::create(&part_path)
            .await
            .map_err(|e| format!("创建临时文件失败: {e}"))?
    };

    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = if resuming { existing_len } else { 0 };
    let mut last_percent: u8 = if total > 0 {
        ((downloaded * 100) / total).min(100) as u8
    } else {
        0
    };

    emit_progress(app, stage, downloaded, total, &format!("正在下载 {label}..."));

    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), stream.next())
        .await
        .map_err(|_| format!("下载 {label} 超时（60秒无数据），重新点击可断点续传"))?
    {
        let bytes = chunk.map_err(|e| format!("读取 {label} 数据流失败: {e}"))?;
        writer
            .write_all(&bytes)
            .await
            .map_err(|e| format!("写入 {label} 失败: {e}"))?;
        downloaded += bytes.len() as u64;

        let percent = if total > 0 {
            ((downloaded * 100) / total).min(100) as u8
        } else {
            0
        };

        if percent != last_percent || (total > 0 && downloaded == total) {
            last_percent = percent;
            emit_progress(app, stage, downloaded, total, &format!("正在下载 {label}..."));
        }
    }

    writer
        .flush()
        .await
        .map_err(|e| format!("刷新文件失败: {e}"))?;
    drop(writer);

    if total > 0 && downloaded < total {
        return Err(format!(
            "{label} 下载中断（{downloaded}/{total} 字节），再次点击可断点续传"
        ));
    }

    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    fs::rename(&part_path, dest_path).map_err(|e| format!("保存 {label} 失败: {e}"))?;
    let _ = fs::remove_file(&url_meta_path);
    Ok(())
}

fn is_valid_zip(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && magic == [0x50, 0x4B, 0x03, 0x04]
}

fn extract_llama_runtime(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    if !is_valid_zip(zip_path) {
        return Err("下载的 llama.cpp 压缩包损坏（非有效 ZIP 文件）".into());
    }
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
    let resp = client
        .get(LLAMA_CPP_RELEASES_API)
        .timeout(Duration::from_secs(20))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("查询 llama.cpp 发布列表失败: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "查询 llama.cpp 发布列表失败 (HTTP {})，请稍后重试或检查网络",
            resp.status()
        ));
    }

    let releases: Vec<GitHubReleaseItem> = resp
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

struct DownloadFlagGuard<'a>(&'a AtomicBool);
impl Drop for DownloadFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Ensures an aborted cold-start future never leaves an unready `llama-server` running.
struct ColdStartGuard<'a> {
    mgr: &'a LocalLlmManager,
    committed: bool,
}
impl Drop for ColdStartGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let taken = self.mgr.process.lock().ok().and_then(|mut g| {
                if g.as_ref().map(|s| !s.ready).unwrap_or(false) {
                    g.take()
                } else {
                    None
                }
            });
            if let Some(mut srv) = taken {
                let _ = srv.child.kill();
                let _ = srv.child.wait();
            }
        }
    }
}

impl LocalLlmManager {
    pub fn touch_used(&self) {
        self.last_used_ms.store(now_ms(), Ordering::SeqCst);
    }

    pub fn begin_request(&self) -> InFlightGuard<'_> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        self.touch_used();
        InFlightGuard(self)
    }

    pub fn status(&self, app: &AppHandle) -> Result<LocalLlmStatus, String> {
        let exe_ok = server_exe_path(app)?.exists();
        let model_path = model_file_path(app)?;
        let model_ok = is_valid_gguf(&model_path);
        let model_size_bytes = fs::metadata(&model_path).map(|m| m.len()).unwrap_or(0);

        let mut guard = self
            .process
            .lock()
            .map_err(|e| format!("读取本地推理进程锁失败: {e}"))?;

        let mut server_running = false;
        let mut server_port = None;

        if let Some(srv) = guard.as_mut() {
            match srv.child.try_wait() {
                Ok(None) => {
                    server_running = srv.ready;
                    if srv.ready {
                        server_port = Some(srv.port);
                    }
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

    /// Stops `llama-server` without holding the mutex across blocking `wait()`.
    pub fn stop(&self) {
        let taken = self.process.lock().ok().and_then(|mut g| g.take());
        if let Some(mut srv) = taken {
            let _ = srv.child.kill();
            let _ = srv.child.wait();
        }
    }

    /// Stops the server automatically if idle for longer than `IDLE_SHUTDOWN_MS`.
    pub fn stop_if_idle(&self, app: &AppHandle) {
        if self.in_flight.load(Ordering::SeqCst) > 0 {
            return;
        }
        let last = self.last_used_ms.load(Ordering::SeqCst);
        if last == 0 || now_ms().saturating_sub(last) < IDLE_SHUTDOWN_MS {
            return;
        }
        // Re-check in_flight & last_used_ms under lock to prevent TOCTOU killing a brand-new request
        let taken = self.process.lock().ok().and_then(|mut g| {
            let cur_last = self.last_used_ms.load(Ordering::SeqCst);
            if self.in_flight.load(Ordering::SeqCst) > 0
                || cur_last == 0
                || now_ms().saturating_sub(cur_last) < IDLE_SHUTDOWN_MS
            {
                None
            } else {
                g.take()
            }
        });
        if let Some(mut srv) = taken {
            let _ = srv.child.kill();
            let _ = srv.child.wait();
            if let Ok(st) = self.status(app) {
                let _ = app.emit("local_llm:status", st);
            }
        }
    }

    pub async fn install_hunyuan(
        &self,
        app: &AppHandle,
        mirror: &str,
    ) -> Result<LocalLlmStatus, String> {
        if self
            .download_in_progress
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("离线模型正在下载中，请勿重复点击".into());
        }
        let _dl_guard = DownloadFlagGuard(&self.download_in_progress);
        let client = shared_http_client();

        let exe_path = server_exe_path(app)?;
        if !exe_path.exists() {
            emit_progress(app, "runtime", 0, 0, "正在获取 llama.cpp 推理引擎地址...");
            let zip_url = find_llama_windows_cpu_zip(client).await?;
            let zip_path = runtime_dir(app)?.join("llama-win-cpu-x64.zip");

            let mut downloaded_ok = false;
            if mirror != "huggingface" {
                let proxied = format!("https://gh-proxy.com/{zip_url}");
                if download_file_with_resume(
                    app,
                    client,
                    &proxied,
                    &zip_path,
                    "runtime",
                    "llama.cpp 推理引擎 (国内加速)",
                )
                .await
                .is_ok()
                    && is_valid_zip(&zip_path)
                {
                    downloaded_ok = true;
                } else {
                    let _ = fs::remove_file(&zip_path);
                }
            }
            if !downloaded_ok {
                download_file_with_resume(
                    app,
                    client,
                    &zip_url,
                    &zip_path,
                    "runtime",
                    "llama.cpp 推理引擎",
                )
                .await?;
            }

            emit_progress(app, "extracting", 100, 100, "正在解压推理引擎...");
            let rdir = runtime_dir(app)?;
            let zpath = zip_path.clone();
            tokio::task::spawn_blocking(move || extract_llama_runtime(&zpath, &rdir))
                .await
                .map_err(|e| format!("解压线程异常: {e}"))??;
            let _ = fs::remove_file(&zip_path);
        }

        let model_path = model_file_path(app)?;
        if !is_valid_gguf(&model_path) {
            let model_url = match mirror {
                "huggingface" => MODEL_URL_HUGGINGFACE,
                _ => MODEL_URL_HF_MIRROR,
            };
            download_file_with_resume(
                app,
                client,
                model_url,
                &model_path,
                "model",
                "混元 HY-MT1.5-1.8B (Q4_K_M)",
            )
            .await?;

            if !is_valid_gguf(&model_path) {
                let _ = fs::remove_file(&model_path);
                return Err("下载的模型文件校验失败（非有效 GGUF），请重试".into());
            }
        }

        emit_progress(app, "done", 100, 100, "离线模型准备就绪");
        let st = self.status(app)?;
        let _ = app.emit("local_llm:status", st.clone());
        Ok(st)
    }

    pub fn delete_model(&self, app: &AppHandle) -> Result<LocalLlmStatus, String> {
        if self.download_in_progress.load(Ordering::SeqCst) {
            return Err("离线模型正在下载中，请等待完成后再删除".into());
        }
        self.stop();
        let model_path = model_file_path(app)?;
        if model_path.exists() {
            fs::remove_file(&model_path).map_err(|e| format!("删除模型文件失败: {e}"))?;
        }
        for ext in ["part", "part.url"] {
            let p = model_path.with_extension(ext);
            if p.exists() {
                let _ = fs::remove_file(p);
            }
        }
        let st = self.status(app)?;
        let _ = app.emit("local_llm:status", st.clone());
        Ok(st)
    }

    /// Single-flight startup: serializes cold starts, caps CPU threads + BELOW_NORMAL priority,
    /// attaches Windows Job Object, and cleans up automatically if aborted mid-startup.
    pub async fn ensure_running(&self, app: &AppHandle) -> Result<u16, String> {
        if let Some(st) = app.try_state::<crate::commands::AppState>() {
            if st.updating.load(Ordering::SeqCst) {
                return Err("应用正在安装更新，暂不启动本地模型".into());
            }
        }

        // Fast path if already running and ready
        {
            let mut guard = self
                .process
                .lock()
                .map_err(|e| format!("读取本地推理进程锁失败: {e}"))?;
            if let Some(srv) = guard.as_mut() {
                if srv.ready && matches!(srv.child.try_wait(), Ok(None)) {
                    self.touch_used();
                    return Ok(srv.port);
                }
                if !matches!(srv.child.try_wait(), Ok(None)) {
                    *guard = None;
                }
            }
        }

        // Single-flight lock prevents duplicate concurrent spawns
        let _start_guard = self.start_mutex.lock().await;

        // Double-check after acquiring start_mutex; reap any leftover unready child
        let leftover = {
            let mut guard = self
                .process
                .lock()
                .map_err(|e| format!("读取本地推理进程锁失败: {e}"))?;
            if let Some(srv) = guard.as_mut() {
                if srv.ready && matches!(srv.child.try_wait(), Ok(None)) {
                    self.touch_used();
                    return Ok(srv.port);
                }
                guard.take()
            } else {
                None
            }
        };
        if let Some(mut stale) = leftover {
            let _ = stale.child.kill();
            let _ = stale.child.wait();
        }

        let exe = server_exe_path(app)?;
        let model = model_file_path(app)?;
        if !exe.exists() || !is_valid_gguf(&model) {
            return Err("尚未安装混元离线模型，请先在「设置 → 离线与更新」一键下载".into());
        }

        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .map_err(|e| format!("分配本地空闲端口失败: {e}"))?;

        // Reserve half of logical cores for OS/DWM/WebView2 so desktop stays responsive
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let threads = (cores / 2).clamp(2, 6).to_string();

        let mut cmd = Command::new(&exe);
        cmd.args([
            "-m",
            &model.to_string_lossy(),
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "-t",
            &threads,
            "-tb",
            &threads,
            "-c",
            "4096",
            "-np",
            "1",
            "--no-webui",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("启动本地 llama-server 失败: {e}"))?;

        // Drain stderr in a bounded 4 KiB buffer so pipe never blocks and crashes produce diagnostics
        let stderr_tail = std::sync::Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let tail_ref = std::sync::Arc::clone(&stderr_tail);
            std::thread::spawn(move || {
                let mut buf = [0u8; 1024];
                loop {
                    match stderr.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let text = String::from_utf8_lossy(&buf[..n]);
                            if let Ok(mut guard) = tail_ref.lock() {
                                guard.push_str(&text);
                                if guard.len() > 4096 {
                                    let keep_from = guard.len() - 4096;
                                    let safe_idx = guard
                                        .char_indices()
                                        .find(|(idx, _)| *idx >= keep_from)
                                        .map(|(idx, _)| idx)
                                        .unwrap_or(0);
                                    guard.drain(..safe_idx);
                                }
                            }
                        }
                    }
                }
            });
        }

        #[cfg(target_os = "windows")]
        let job = attach_kill_on_close_job(&child);

        // Register immediately so `stop()`, app exit, or future abort cleans up the cold-starting server
        {
            let mut guard = self
                .process
                .lock()
                .map_err(|e| format!("写入本地推理进程锁失败: {e}"))?;
            *guard = Some(RunningServer {
                child,
                port,
                ready: false,
                #[cfg(target_os = "windows")]
                _job: job,
            });
        }
        let mut cold_guard = ColdStartGuard {
            mgr: self,
            committed: false,
        };

        // Poll /health with no_proxy client and fail-fast if child exits or stop() was called
        let health_url = format!("http://127.0.0.1:{port}/health");
        let mut ready = false;
        for _ in 0..100 {
            {
                let mut guard = self
                    .process
                    .lock()
                    .map_err(|e| format!("读取本地推理进程锁失败: {e}"))?;
                let Some(srv) = guard.as_mut() else {
                    return Err("本地混元推理服务已取消启动".into());
                };
                if let Ok(Some(exit_status)) = srv.child.try_wait() {
                    *guard = None;
                    let diag = stderr_tail
                        .lock()
                        .ok()
                        .map(|s| s.trim().chars().take(240).collect::<String>())
                        .unwrap_or_default();
                    let extra = if diag.is_empty() {
                        String::new()
                    } else {
                        format!("；日志: {diag}")
                    };
                    return Err(format!(
                        "本地混元推理进程异常退出 ({exit_status})，请检查内存是否充足或模型是否完整{extra}"
                    ));
                }
            }

            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Ok(resp) = shared_local_client()
                .get(&health_url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                if resp.status().is_success() {
                    ready = true;
                    break;
                }
            }
        }

        if !ready {
            self.stop();
            return Err("本地混元推理服务启动超时，请检查内存是否充足".into());
        }

        {
            let mut guard = self
                .process
                .lock()
                .map_err(|e| format!("更新本地推理进程状态失败: {e}"))?;
            if let Some(srv) = guard.as_mut() {
                srv.ready = true;
                cold_guard.committed = true;
            } else {
                return Err("本地混元推理服务已停止".into());
            }
        }

        self.touch_used();
        if let Ok(st) = self.status(app) {
            let _ = app.emit("local_llm:status", st);
        }

        Ok(port)
    }
}
