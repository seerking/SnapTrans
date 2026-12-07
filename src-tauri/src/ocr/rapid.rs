use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::providers::shared_http_client;

const RAPID_OCR_GITHUB_URL: &str =
    "https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z";
const RAPID_OCR_MIRROR_URL: &str =
    "https://gh-proxy.com/https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z";
const IDLE_SHUTDOWN_MS: u64 = 10 * 60 * 1000;

pub struct RapidOcrManager {
    process: Mutex<Option<RapidOcrProcess>>,
    download_in_progress: AtomicBool,
    last_used_ms: AtomicU64,
}

struct RapidOcrProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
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

impl Default for RapidOcrManager {
    fn default() -> Self {
        Self {
            process: Mutex::new(None),
            download_in_progress: AtomicBool::new(false),
            last_used_ms: AtomicU64::new(0),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RapidOcrStatus {
    pub installed: bool,
    pub running: bool,
    pub dir_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RapidOcrProgressEvent {
    pub stage: String,
    pub downloaded: u64,
    pub total: u64,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Deserialize)]
struct RapidOcrTextItem {
    text: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn rapid_root_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("无法获取应用数据目录: {e}"))?
        .join("ocr")
        .join("rapid");
    fs::create_dir_all(&dir).map_err(|e| format!("创建 rapid ocr 目录失败: {e}"))?;
    Ok(dir)
}

fn find_rapid_exe(dir: &Path) -> Option<PathBuf> {
    let candidates = ["RapidOCR-json.exe", "RapidOCR_json.exe"];
    for name in candidates {
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
    }
    // Check one nested folder level (standard 7z archive layout)
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                for name in candidates {
                    let nested = path.join(name);
                    if nested.is_file() {
                        return Some(nested);
                    }
                }
            }
        }
    }
    None
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                total = total.saturating_add(dir_size(&p));
            } else if let Ok(m) = fs::metadata(&p) {
                total = total.saturating_add(m.len());
            }
        }
    }
    total
}

fn emit_progress(app: &AppHandle, stage: &str, downloaded: u64, total: u64, message: &str) {
    let percent = if total > 0 {
        ((downloaded * 100) / total).min(100) as u8
    } else {
        0
    };
    let _ = app.emit(
        "rapid_ocr:progress",
        RapidOcrProgressEvent {
            stage: stage.into(),
            downloaded,
            total,
            percent,
            message: message.into(),
        },
    );
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn encode_bgra8_as_bmp_base64(bgra: &[u8], w: u32, h: u32) -> String {
    let pixel_bytes = bgra.len() as u32;
    let file_size = 54u32.saturating_add(pixel_bytes);
    let mut buf = Vec::with_capacity(54 + bgra.len());
    let mut header = [0u8; 54];
    header[0..2].copy_from_slice(b"BM");
    header[2..6].copy_from_slice(&file_size.to_le_bytes());
    header[10..14].copy_from_slice(&54u32.to_le_bytes());
    header[14..18].copy_from_slice(&40u32.to_le_bytes());
    header[18..22].copy_from_slice(&(w as i32).to_le_bytes());
    header[22..26].copy_from_slice(&(-(h as i32)).to_le_bytes());
    header[26..28].copy_from_slice(&1u16.to_le_bytes());
    header[28..30].copy_from_slice(&32u16.to_le_bytes());
    header[34..38].copy_from_slice(&pixel_bytes.to_le_bytes());
    buf.extend_from_slice(&header);
    buf.extend_from_slice(bgra);
    encode_base64(&buf)
}

fn spawn_rapid_process(exe_path: &Path) -> Result<RapidOcrProcess, String> {
    let work_dir = exe_path
        .parent()
        .ok_or_else(|| "无法定位 RapidOCR 工作目录".to_string())?;

    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let num_thread = format!("--numThread={}", (cores / 2).clamp(2, 4));

    let mut cmd = Command::new(exe_path);
    cmd.current_dir(work_dir)
        // Use ASCII-escaped JSON (`--ensureAscii=1`) so GBK/CP936 Windows locales never corrupt UTF-8
        .args(["--ensureAscii=1", &num_thread])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 RapidOCR-json 失败: {e}"))?;

    #[cfg(target_os = "windows")]
    let job = attach_kill_on_close_job(&child);

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "无法获取 RapidOCR stdin".to_string())?;
    let raw_stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法获取 RapidOCR stdout".to_string())?;
    let mut stdout = BufReader::new(raw_stdout);

    // Wait for "OCR init completed" banner using raw byte reads (immune to GBK/non-UTF-8 bytes)
    let mut raw_line = Vec::with_capacity(256);
    let mut ready = false;
    for _ in 0..40 {
        raw_line.clear();
        match stdout.read_until(b'\n', &mut raw_line) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&raw_line);
                if text.contains("OCR init completed") {
                    ready = true;
                    break;
                }
            }
            Err(_) => break,
        }
    }

    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        return Err("RapidOCR-json 初始化失败".into());
    }

    Ok(RapidOcrProcess {
        child,
        stdin,
        stdout,
        #[cfg(target_os = "windows")]
        _job: job,
    })
}

struct DownloadFlagGuard<'a>(&'a AtomicBool);
impl Drop for DownloadFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl RapidOcrManager {
    pub fn is_installed(&self, app: &AppHandle) -> bool {
        rapid_root_dir(app)
            .ok()
            .and_then(|d| find_rapid_exe(&d))
            .is_some()
    }

    pub fn status(&self, app: &AppHandle) -> Result<RapidOcrStatus, String> {
        let root = rapid_root_dir(app)?;
        let installed = find_rapid_exe(&root).is_some();
        let dir_size_bytes = if installed { dir_size(&root) } else { 0 };

        let mut running = false;
        if let Ok(mut guard) = self.process.lock() {
            if let Some(proc) = guard.as_mut() {
                if matches!(proc.child.try_wait(), Ok(None)) {
                    running = true;
                } else {
                    *guard = None;
                }
            }
        }

        Ok(RapidOcrStatus {
            installed,
            running,
            dir_size_bytes,
        })
    }

    pub fn stop(&self) {
        let taken = self.process.lock().ok().and_then(|mut g| g.take());
        if let Some(mut proc) = taken {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
        }
    }

    pub fn stop_if_idle(&self, app: &AppHandle) {
        let last = self.last_used_ms.load(Ordering::SeqCst);
        if last == 0 || now_ms().saturating_sub(last) < IDLE_SHUTDOWN_MS {
            return;
        }
        let is_running = self.process.lock().map(|g| g.is_some()).unwrap_or(false);
        if is_running {
            self.stop();
            if let Ok(st) = self.status(app) {
                let _ = app.emit("rapid_ocr:status", st);
            }
        }
    }

    pub async fn install(&self, app: &AppHandle, mirror: &str) -> Result<RapidOcrStatus, String> {
        if self
            .download_in_progress
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("RapidOCR 正在下载中，请勿重复点击".into());
        }
        let _dl_guard = DownloadFlagGuard(&self.download_in_progress);

        let root = rapid_root_dir(app)?;
        let archive_path = root.join("RapidOCR-json_v0.2.0.7z");
        let part_path = archive_path.with_extension("part");
        let url = match mirror {
            "gh_proxy" => RAPID_OCR_MIRROR_URL,
            _ => RAPID_OCR_GITHUB_URL,
        };

        let mut existing_len = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        let mut req = shared_http_client().get(url);
        if existing_len > 0 {
            req = req.header("Range", format!("bytes={existing_len}-"));
        }

        let mut resp = req
            .send()
            .await
            .map_err(|e| format!("下载 RapidOCR 失败: {e}"))?;

        if resp.status().as_u16() == 416 && existing_len > 0 {
            let _ = fs::remove_file(&part_path);
            existing_len = 0;
            resp = shared_http_client()
                .get(url)
                .send()
                .await
                .map_err(|e| format!("重下 RapidOCR 失败: {e}"))?;
        }

        let status = resp.status();
        if !status.is_success() && status.as_u16() != 206 {
            return Err(format!("下载 RapidOCR 返回错误状态码: {status}"));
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
                .map_err(|e| format!("打开续传文件失败: {e}"))?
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

        emit_progress(app, "downloading", downloaded, total, "正在下载 RapidOCR (PP-OCR ONNX)...");

        while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), stream.next())
            .await
            .map_err(|_| "下载 RapidOCR 超时，重新点击可断点续传".to_string())?
        {
            let bytes = chunk.map_err(|e| format!("读取下载流失败: {e}"))?;
            writer
                .write_all(&bytes)
                .await
                .map_err(|e| format!("写入压缩包失败: {e}"))?;
            downloaded += bytes.len() as u64;

            let percent = if total > 0 {
                ((downloaded * 100) / total).min(100) as u8
            } else {
                0
            };

            if percent != last_percent || (total > 0 && downloaded == total) {
                last_percent = percent;
                emit_progress(app, "downloading", downloaded, total, "正在下载 RapidOCR (PP-OCR ONNX)...");
            }
        }

        writer.flush().await.map_err(|e| format!("刷新文件失败: {e}"))?;
        drop(writer);

        if total > 0 && downloaded < total {
            return Err(format!(
                "RapidOCR 下载中断（{downloaded}/{total} 字节），再次点击可断点续传"
            ));
        }

        if archive_path.exists() {
            let _ = fs::remove_file(&archive_path);
        }
        fs::rename(&part_path, &archive_path).map_err(|e| format!("保存压缩包失败: {e}"))?;

        emit_progress(app, "extracting", 100, 100, "正在解压 RapidOCR 引擎与模型...");
        let src = archive_path.clone();
        let dst = root.clone();
        tokio::task::spawn_blocking(move || {
            sevenz_rust::decompress_file(&src, &dst)
                .map_err(|e| format!("解压 RapidOCR 7z 失败: {e}"))
        })
        .await
        .map_err(|e| format!("解压线程异常: {e}"))??;

        let _ = fs::remove_file(&archive_path);

        if find_rapid_exe(&root).is_none() {
            return Err("解压完成但未找到 RapidOCR-json.exe".into());
        }

        emit_progress(app, "done", 100, 100, "RapidOCR 离线引擎已就绪");
        let st = self.status(app)?;
        let _ = app.emit("rapid_ocr:status", st.clone());
        Ok(st)
    }

    pub fn delete(&self, app: &AppHandle) -> Result<RapidOcrStatus, String> {
        self.stop();
        let root = rapid_root_dir(app)?;
        if root.exists() {
            fs::remove_dir_all(&root).map_err(|e| format!("删除 RapidOCR 目录失败: {e}"))?;
            fs::create_dir_all(&root).map_err(|e| format!("重建目录失败: {e}"))?;
        }
        let st = self.status(app)?;
        let _ = app.emit("rapid_ocr:status", st.clone());
        Ok(st)
    }

    /// Blocking recognition call (intended to run inside `spawn_blocking`).
    pub fn recognize_bgra8_blocking(
        &self,
        app: &AppHandle,
        bgra: &[u8],
        width: u32,
        height: u32,
    ) -> Result<String, String> {
        let root = rapid_root_dir(app)?;
        let exe = find_rapid_exe(&root).ok_or_else(|| "RapidOCR 尚未安装".to_string())?;

        let b64 = encode_bgra8_as_bmp_base64(bgra, width, height);
        let payload = json!({ "image_base64": b64 }).to_string();

        let mut spawned_now = false;
        let res = {
            let mut guard = self
                .process
                .lock()
                .map_err(|e| format!("获取 RapidOCR 进程锁失败: {e}"))?;

            let need_spawn = match guard.as_mut() {
                Some(p) => !matches!(p.child.try_wait(), Ok(None)),
                None => true,
            };
            if need_spawn {
                *guard = Some(spawn_rapid_process(&exe)?);
                spawned_now = true;
            }

            let proc = guard
                .as_mut()
                .ok_or_else(|| "RapidOCR 进程不可用".to_string())?;

            if let Err(e) = writeln!(proc.stdin, "{payload}").and_then(|_| proc.stdin.flush()) {
                if let Some(mut dead) = guard.take() {
                    let _ = dead.child.kill();
                    let _ = dead.child.wait();
                }
                return Err(format!("发送 OCR 请求失败: {e}"));
            }

            let mut resp_bytes = Vec::with_capacity(4096);
            match proc.stdout.read_until(b'\n', &mut resp_bytes) {
                Ok(0) => {
                    if let Some(mut dead) = guard.take() {
                        let _ = dead.child.kill();
                        let _ = dead.child.wait();
                    }
                    return Err("RapidOCR 进程意外关闭".into());
                }
                Err(e) => {
                    if let Some(mut dead) = guard.take() {
                        let _ = dead.child.kill();
                        let _ = dead.child.wait();
                    }
                    return Err(format!("读取 OCR 响应失败: {e}"));
                }
                Ok(_) => {}
            }

            self.last_used_ms.store(now_ms(), Ordering::SeqCst);

            let resp_text = String::from_utf8_lossy(&resp_bytes);
            let parsed: Value = match serde_json::from_str(resp_text.trim()) {
                Ok(v) => v,
                Err(e) => {
                    if let Some(mut dead) = guard.take() {
                        let _ = dead.child.kill();
                        let _ = dead.child.wait();
                    }
                    return Err(format!("解析 RapidOCR 响应失败: {e}"));
                }
            };

            let code = parsed.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
            if code == 101 {
                Ok(String::new())
            } else if code != 100 {
                let msg = parsed
                    .get("data")
                    .and_then(|d| d.as_str())
                    .unwrap_or("未知错误");
                Err(format!("RapidOCR 返回错误 ({code}): {msg}"))
            } else {
                let items: Vec<RapidOcrTextItem> = parsed
                    .get("data")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();

                let mut merged = String::new();
                for item in items {
                    let cleaned = item.text.trim();
                    if cleaned.is_empty() {
                        continue;
                    }
                    if merged.ends_with('-') && !cleaned.starts_with(' ') {
                        merged.pop();
                        merged.push_str(cleaned);
                    } else {
                        if !merged.is_empty() {
                            merged.push('\n');
                        }
                        merged.push_str(cleaned);
                    }
                }

                Ok(merged)
            }
        };

        if spawned_now {
            if let Ok(st) = self.status(app) {
                let _ = app.emit("rapid_ocr:status", st);
            }
        }

        res
    }
}
