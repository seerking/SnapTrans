use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::assets::{verify_pinned_file, RAPID_OCR};
use crate::providers::shared_http_client;

const RAPID_OCR_MIN_ARCHIVE_BYTES: u64 = 5_000_000;
const IDLE_SHUTDOWN_MS: u64 = 10 * 60 * 1000;
const OCR_IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_OCR_DIM: u32 = 2400;

pub struct RapidOcrManager {
    process: Mutex<Option<RapidOcrProcess>>,
    download_in_progress: AtomicBool,
    last_used_ms: AtomicU64,
}

struct RapidOcrProcess {
    child: Child,
    req_tx: std_mpsc::SyncSender<String>,
    resp_rx: std_mpsc::Receiver<Result<String, String>>,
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
    #[serde(rename = "box", default)]
    box_points: Option<[[f64; 2]; 4]>,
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

fn downscale_bgra8_if_needed(bgra: &[u8], w: u32, h: u32) -> (std::borrow::Cow<'_, [u8]>, u32, u32) {
    if w <= MAX_OCR_DIM && h <= MAX_OCR_DIM {
        return (std::borrow::Cow::Borrowed(bgra), w, h);
    }
    let scale = (MAX_OCR_DIM as f64) / (w.max(h) as f64);
    let nw = ((w as f64) * scale).round().max(1.0) as u32;
    let nh = ((h as f64) * scale).round().max(1.0) as u32;
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for y in 0..nh {
        let sy = ((y as u64) * (h as u64) / (nh as u64)).min((h - 1) as u64) as usize;
        for x in 0..nw {
            let sx = ((x as u64) * (w as u64) / (nw as u64)).min((w - 1) as u64) as usize;
            let src_idx = (sy * (w as usize) + sx) * 4;
            let dst_idx = ((y as usize) * (nw as usize) + (x as usize)) * 4;
            dst[dst_idx..dst_idx + 4].copy_from_slice(&bgra[src_idx..src_idx + 4]);
        }
    }
    (std::borrow::Cow::Owned(dst), nw, nh)
}

pub(crate) fn encode_bgra8_as_png_base64(bgra: &[u8], w: u32, h: u32) -> String {
    if w == 0 || h == 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
        return String::new();
    }
    let (pixels, pw, ph) = downscale_bgra8_if_needed(bgra, w, h);
    let mut rgb = Vec::with_capacity((pw as usize) * (ph as usize) * 3);
    for px in pixels.chunks_exact(4) {
        // BGRA -> opaque RGB (ignores GDI BitBlt alpha=0)
        rgb.push(px[2]);
        rgb.push(px[1]);
        rgb.push(px[0]);
    }

    let mut png_buf = Vec::with_capacity((rgb.len() / 4).max(1024));
    {
        let mut encoder = png::Encoder::new(&mut png_buf, pw, ph);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let Ok(mut writer) = encoder.write_header() else {
            return String::new();
        };
        if writer.write_image_data(&rgb).is_err() {
            return String::new();
        }
    }
    encode_base64(&png_buf)
}

fn should_join_hyphen(merged: &str, next_line: &str) -> bool {
    if !merged.ends_with('-') {
        return false;
    }
    let prev_char = merged[..merged.len() - 1].chars().next_back();
    let next_char = next_line.chars().next();
    matches!(prev_char, Some(p) if p.is_ascii_alphabetic())
        && matches!(next_char, Some(n) if n.is_ascii_lowercase())
}

fn is_valid_7z_archive(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if meta.len() < RAPID_OCR_MIN_ARCHIVE_BYTES {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 6];
    f.read_exact(&mut magic).is_ok() && magic == [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]
}

fn is_safe_archive_entry_path(entry_name: &str) -> bool {
    let p = Path::new(entry_name);
    if p.is_absolute() {
        return false;
    }
    for comp in p.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return false,
            _ => {}
        }
    }
    true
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

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "无法获取 RapidOCR stdin".to_string())?;
    let raw_stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法获取 RapidOCR stdout".to_string())?;

    let (init_tx, init_rx) = std_mpsc::sync_channel::<bool>(1);
    let (req_tx, req_rx) = std_mpsc::sync_channel::<String>(1);
    let (resp_tx, resp_rx) = std_mpsc::sync_channel::<Result<String, String>>(1);

    // Dedicated I/O worker thread so callers can enforce strict timeouts and never deadlock
    std::thread::spawn(move || {
        let mut stdout = BufReader::new(raw_stdout);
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
        let _ = init_tx.send(ready);
        if !ready {
            return;
        }

        let mut resp_bytes = Vec::with_capacity(4096);
        while let Ok(payload) = req_rx.recv() {
            if let Err(e) = writeln!(stdin, "{payload}").and_then(|_| stdin.flush()) {
                let _ = resp_tx.send(Err(format!("发送 OCR 请求失败: {e}")));
                break;
            }
            resp_bytes.clear();
            match stdout.read_until(b'\n', &mut resp_bytes) {
                Ok(0) => {
                    let _ = resp_tx.send(Err("RapidOCR 进程意外关闭".into()));
                    break;
                }
                Err(e) => {
                    let _ = resp_tx.send(Err(format!("读取 OCR 响应失败: {e}")));
                    break;
                }
                Ok(_) => {
                    let text = String::from_utf8_lossy(&resp_bytes).into_owned();
                    if resp_tx.send(Ok(text)).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let ready = init_rx.recv_timeout(OCR_IO_TIMEOUT).unwrap_or(false);
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        return Err("RapidOCR-json 初始化失败或超时".into());
    }

    Ok(RapidOcrProcess {
        child,
        req_tx,
        resp_rx,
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
        let taken = self.process.lock().ok().and_then(|mut g| {
            let cur_last = self.last_used_ms.load(Ordering::SeqCst);
            if cur_last == 0 || now_ms().saturating_sub(cur_last) < IDLE_SHUTDOWN_MS {
                None
            } else {
                g.take()
            }
        });
        if let Some(mut proc) = taken {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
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
        let url_meta_path = archive_path.with_extension("part.url");
        let url = match mirror {
            "gh_proxy" => RAPID_OCR.mirror_url.unwrap_or(RAPID_OCR.url),
            _ => RAPID_OCR.url,
        };

        // Reset partial file if mirror/URL changed to prevent concatenating mismatched bytes
        let prev_url = fs::read_to_string(&url_meta_path).unwrap_or_default();
        if prev_url.trim() != url {
            let _ = fs::remove_file(&part_path);
            let _ = fs::write(&url_meta_path, url);
        }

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
        if let Some(ct) = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
        {
            if ct.to_ascii_lowercase().contains("text/html") {
                let _ = fs::remove_file(&part_path);
                return Err("下载源返回了 HTML 错误页面，请切换下载源重试".into());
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
        if !is_valid_7z_archive(&part_path) {
            let _ = fs::remove_file(&part_path);
            let _ = fs::remove_file(&url_meta_path);
            return Err("下载的 RapidOCR 压缩包校验失败（文件损坏或非 7z 归档），请切换下载源重试".into());
        }

        // Mirror bytes are trusted only if they match the pinned digest.
        if let Err(e) = verify_pinned_file(&part_path, &RAPID_OCR) {
            let _ = fs::remove_file(&part_path);
            let _ = fs::remove_file(&url_meta_path);
            return Err(e);
        }

        if archive_path.exists() {
            let _ = fs::remove_file(&archive_path);
        }
        fs::rename(&part_path, &archive_path).map_err(|e| format!("保存压缩包失败: {e}"))?;
        let _ = fs::remove_file(&url_meta_path);

        emit_progress(app, "extracting", 100, 100, "正在解压 RapidOCR 引擎与模型...");
        let src = archive_path.clone();
        let dst = root.clone();
        tokio::task::spawn_blocking(move || {
            sevenz_rust::decompress_file_with_extract_fn(&src, &dst, |entry, reader, dest| {
                if !is_safe_archive_entry_path(entry.name()) {
                    return Err(sevenz_rust::Error::other("检测到非法压缩包路径，已中止解压"));
                }
                sevenz_rust::default_entry_extract_fn(entry, reader, dest)
            })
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
        if self.download_in_progress.load(Ordering::SeqCst) {
            return Err("RapidOCR 正在下载安装中，请等待完成后再删除".into());
        }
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

    /// Pre-warms the RapidOCR sidecar process in the background while the user draws a selection,
    /// hiding cold-start latency (~300-600 ms) behind user interaction time.
    pub fn warmup_blocking(&self, app: &AppHandle) {
        let Ok(root) = rapid_root_dir(app) else {
            return;
        };
        let Some(exe) = find_rapid_exe(&root) else {
            return;
        };

        let mut spawned_now = false;
        if let Ok(mut guard) = self.process.lock() {
            let need_spawn = match guard.as_mut() {
                Some(p) => !matches!(p.child.try_wait(), Ok(None)),
                None => true,
            };
            if need_spawn {
                if let Some(mut old) = guard.take() {
                    let _ = old.child.kill();
                    let _ = old.child.wait();
                }
                if let Ok(proc) = spawn_rapid_process(&exe) {
                    *guard = Some(proc);
                    self.last_used_ms.store(now_ms(), Ordering::SeqCst);
                    spawned_now = true;
                }
            }
        }

        if spawned_now {
            if let Ok(st) = self.status(app) {
                let _ = app.emit("rapid_ocr:status", st);
            }
        }
    }

    /// Blocking recognition call for raw BGRA8 pixels (encodes as opaque RGB PNG).
    pub fn recognize_bgra8_blocking(
        &self,
        app: &AppHandle,
        bgra: &[u8],
        width: u32,
        height: u32,
    ) -> Result<String, String> {
        let b64 = encode_bgra8_as_png_base64(bgra, width, height);
        if b64.is_empty() {
            return Err("选区图像编码失败".into());
        }
        self.recognize_base64_blocking(app, &b64)
    }

    /// Blocking recognition call for Base64-encoded PNG/JPEG/BMP/WebP image data.
    pub fn recognize_base64_blocking(
        &self,
        app: &AppHandle,
        image_base64: &str,
    ) -> Result<String, String> {
        let root = rapid_root_dir(app)?;
        let exe = find_rapid_exe(&root).ok_or_else(|| "RapidOCR 尚未安装".to_string())?;

        let clean_b64 = match image_base64.find(',') {
            Some(idx) if image_base64[..idx].contains("base64") => &image_base64[idx + 1..],
            _ => image_base64,
        }
        .trim();
        if clean_b64.is_empty() {
            return Err("图片数据为空".into());
        }

        // Build JSON directly without an extra serde_json::Value clone
        let mut payload = String::with_capacity(clean_b64.len() + 24);
        payload.push_str(r#"{"image_base64":""#);
        payload.push_str(clean_b64);
        payload.push_str(r#""}"#);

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
                if let Some(mut old) = guard.take() {
                    let _ = old.child.kill();
                    let _ = old.child.wait();
                }
                *guard = Some(spawn_rapid_process(&exe)?);
                spawned_now = true;
            }

            let proc = guard
                .as_mut()
                .ok_or_else(|| "RapidOCR 进程不可用".to_string())?;

            if proc.req_tx.send(payload).is_err() {
                if let Some(mut dead) = guard.take() {
                    let _ = dead.child.kill();
                    let _ = dead.child.wait();
                }
                return Err("RapidOCR 管道已断开".into());
            }

            let resp_text = match proc.resp_rx.recv_timeout(OCR_IO_TIMEOUT) {
                Ok(Ok(txt)) => txt,
                Ok(Err(e)) => {
                    if let Some(mut dead) = guard.take() {
                        let _ = dead.child.kill();
                        let _ = dead.child.wait();
                    }
                    return Err(e);
                }
                Err(_) => {
                    if let Some(mut dead) = guard.take() {
                        let _ = dead.child.kill();
                        let _ = dead.child.wait();
                    }
                    return Err("RapidOCR 识别超时（15秒），已自动重启保护".into());
                }
            };

            self.last_used_ms.store(now_ms(), Ordering::SeqCst);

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

                let mut blocks: Vec<crate::ocr::layout::OcrTextBlock> = Vec::new();
                let mut all_have_box = !items.is_empty();
                for item in &items {
                    let cleaned = item.text.trim();
                    if cleaned.is_empty() {
                        continue;
                    }
                    if let Some(quad) = item.box_points {
                        blocks.push(crate::ocr::layout::OcrTextBlock::from_quad(
                            cleaned.to_string(),
                            quad,
                        ));
                    } else {
                        all_have_box = false;
                    }
                }

                if all_have_box && !blocks.is_empty() {
                    Ok(crate::ocr::layout::merge_text_blocks(&blocks))
                } else {
                    let mut merged = String::new();
                    for item in items {
                        let cleaned = item.text.trim();
                        if cleaned.is_empty() {
                            continue;
                        }
                        if should_join_hyphen(&merged, cleaned) {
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
