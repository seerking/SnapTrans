//! Shared downloader for pinned engine/model assets.
//!
//! `local_llm` and `ocr::rapid` previously each carried a near-identical copy
//! of: URL-change partial reset, HTTP Range resume, 416 restart, HTML
//! error-page rejection, 60s stall timeout, percent-throttled progress
//! events, byte-length verification, and the `.part` -> destination rename.
//! That logic lives here once, parameterized by URL/mirror choice (the
//! caller picks), destination path, progress callback, user-facing messages,
//! and optional pinned-asset verification.
//!
//! The app updater cannot use [`download_with_resume`]: tauri-plugin-updater
//! owns its signed download+install and exposes no Range/destination control.
//! It reuses the pieces that do apply — [`DownloadGuard`] (single-flight) and
//! [`AtomicProgress`] (percent-throttled progress) — instead.

use futures_util::StreamExt;
use reqwest::Client;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufWriter};

use crate::assets::{verify_pinned_file, PinnedAsset};
use crate::error::{AppError, AppResult};
use crate::logging;

/// Single-flight guard: acquiring fails while another download holds the
/// flag; dropping the guard (including on early return/panic unwind) clears
/// it. Replaces the per-manager `DownloadFlagGuard` copies.
#[derive(Debug)]
pub struct DownloadGuard<'a>(&'a AtomicBool);

impl<'a> DownloadGuard<'a> {
    pub fn try_acquire(flag: &'a AtomicBool, busy_message: impl Into<String>) -> AppResult<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| AppError::download(busy_message))?;
        Ok(Self(flag))
    }
}

impl Drop for DownloadGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Completion percent, clamped to 100; 0 when the total is unknown.
pub fn percent(downloaded: u64, total: u64) -> u8 {
    if total > 0 {
        ((downloaded * 100) / total).min(100) as u8
    } else {
        0
    }
}

/// Thread-safe progress accumulator for callback-driven downloads (the
/// updater plugin reports chunk lengths from its own task). `add_chunk`
/// returns the `(downloaded, total, percent)` to emit, or `None` when the
/// percent has not changed since the last emission.
#[derive(Default)]
pub struct AtomicProgress {
    downloaded: AtomicU64,
    last_percent: AtomicU8,
}

impl AtomicProgress {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_chunk(&self, chunk_length: u64, total: u64) -> Option<(u64, u64, u8)> {
        let downloaded = self.downloaded.fetch_add(chunk_length, Ordering::SeqCst) + chunk_length;
        let pct = percent(downloaded, total);
        let prev = self.last_percent.load(Ordering::SeqCst);
        if pct != prev || (total > 0 && downloaded == total) {
            self.last_percent.store(pct, Ordering::SeqCst);
            Some((downloaded, total, pct))
        } else {
            None
        }
    }
}

/// User-facing messages for one download. [`DownloadMessages::for_label`]
/// reproduces the wording previously hard-coded in `local_llm`; callers with
/// their own established wording (RapidOCR) override individual fields so no
/// message changes.
pub struct DownloadMessages {
    /// Prefix for `下载 {label} 失败: {e}` style send failures.
    pub send_failed: String,
    pub retry_failed: String,
    pub status_failed: String,
    pub html_error: String,
    pub open_resume_failed: String,
    pub create_failed: String,
    pub timeout: String,
    pub stream_failed: String,
    pub write_failed: String,
    pub flush_failed: String,
    /// Label used in `{label} 下载中断（{downloaded}/{total} 字节），…`.
    pub interrupted_label: String,
    pub save_failed: String,
}

impl DownloadMessages {
    pub fn for_label(label: &str) -> Self {
        Self {
            send_failed: format!("下载 {label} 失败"),
            retry_failed: format!("重下 {label} 失败"),
            status_failed: format!("下载 {label} 返回错误状态码"),
            html_error: format!("下载 {label} 返回了 HTML 错误页面，请切换下载源重试"),
            open_resume_failed: "打开断点续传文件失败".into(),
            create_failed: "创建临时文件失败".into(),
            timeout: format!("下载 {label} 超时（60秒无数据），重新点击可断点续传"),
            stream_failed: format!("读取 {label} 数据流失败"),
            write_failed: format!("写入 {label} 失败"),
            flush_failed: "刷新文件失败".into(),
            interrupted_label: label.into(),
            save_failed: format!("保存 {label} 失败"),
        }
    }
}

/// Everything that differs between the pinned-asset downloads.
pub struct DownloadSpec<'a> {
    /// URL chosen by the caller (canonical or mirror).
    pub url: &'a str,
    /// Final destination; bytes land in `<dest>.part` first and are renamed
    /// over `dest` only after verification.
    pub dest_path: &'a Path,
    pub messages: DownloadMessages,
    /// When set, the downloaded `.part` file must match the pinned size and
    /// SHA-256 (see `crate::assets`) before it is renamed into place; on
    /// mismatch the partial file is deleted and the error returned.
    pub pinned: Option<&'a PinnedAsset>,
    /// Extra format check on the `.part` file (e.g. RapidOCR's 7z magic),
    /// run before the pinned-digest check to preserve error precedence.
    pub validate_part: Option<fn(&Path) -> AppResult<()>>,
}

fn part_paths(dest_path: &Path) -> (PathBuf, PathBuf) {
    (
        dest_path.with_extension("part"),
        dest_path.with_extension("part.url"),
    )
}

/// Async streaming downloader with HTTP Range resume support, URL-change
/// reset, HTML error-page rejection, and strict byte-length verification.
///
/// `on_progress(downloaded, total)` is invoked once at the start and then
/// only when the completion percent changes (or the download completes), so
/// callers can emit their own progress event shape without flooding IPC.
pub async fn download_with_resume(
    client: &Client,
    spec: DownloadSpec<'_>,
    on_progress: &mut (dyn FnMut(u64, u64) + Send),
) -> AppResult<()> {
    // Host + file name only: full URLs can carry mirror tokens, and
    // destination paths contain the Windows user name.
    let host = logging::endpoint_host(spec.url);
    let file = spec
        .dest_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let started = std::time::Instant::now();
    logging::info(
        "download.start",
        &[("host", host.as_str()), ("file", file.as_str())],
    );
    let result = download_with_resume_inner(client, spec, on_progress).await;
    let elapsed_ms = started.elapsed().as_millis().to_string();
    match &result {
        Ok(()) => logging::info(
            "download.done",
            &[
                ("host", host.as_str()),
                ("file", file.as_str()),
                ("elapsed_ms", elapsed_ms.as_str()),
            ],
        ),
        Err(err) => logging::log_app_error(
            "download.failed",
            err,
            &[
                ("host", host.as_str()),
                ("file", file.as_str()),
                ("elapsed_ms", elapsed_ms.as_str()),
            ],
        ),
    }
    result
}

async fn download_with_resume_inner(
    client: &Client,
    spec: DownloadSpec<'_>,
    on_progress: &mut (dyn FnMut(u64, u64) + Send),
) -> AppResult<()> {
    let DownloadSpec {
        url,
        dest_path,
        messages,
        pinned,
        validate_part,
    } = spec;
    let (part_path, url_meta_path) = part_paths(dest_path);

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
        .map_err(|e| AppError::download(format!("{}: {e}", messages.send_failed)))?;

    if resp.status().as_u16() == 416 && existing_len > 0 {
        let _ = fs::remove_file(&part_path);
        existing_len = 0;
        resp = client
            .get(url)
            .send()
            .await
            .map_err(|e| AppError::download(format!("{}: {e}", messages.retry_failed)))?;
    }

    let status = resp.status();
    if !status.is_success() && status.as_u16() != 206 {
        return Err(AppError::download(format!(
            "{}: {status}",
            messages.status_failed
        )));
    }
    if let Some(ct) = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
    {
        if ct.to_ascii_lowercase().contains("text/html") {
            let _ = fs::remove_file(&part_path);
            let _ = fs::remove_file(&url_meta_path);
            return Err(AppError::download(messages.html_error));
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
            .map_err(|e| AppError::io(format!("{}: {e}", messages.open_resume_failed)))?
    } else {
        tokio::fs::File::create(&part_path)
            .await
            .map_err(|e| AppError::io(format!("{}: {e}", messages.create_failed)))?
    };

    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let mut stream = resp.bytes_stream();
    let mut downloaded: u64 = if resuming { existing_len } else { 0 };
    let mut last_percent = percent(downloaded, total);

    on_progress(downloaded, total);

    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(60), stream.next())
        .await
        .map_err(|_| AppError::download(messages.timeout.clone()))?
    {
        let bytes =
            chunk.map_err(|e| AppError::download(format!("{}: {e}", messages.stream_failed)))?;
        writer
            .write_all(&bytes)
            .await
            .map_err(|e| AppError::io(format!("{}: {e}", messages.write_failed)))?;
        downloaded += bytes.len() as u64;

        let pct = percent(downloaded, total);
        if pct != last_percent || (total > 0 && downloaded == total) {
            last_percent = pct;
            on_progress(downloaded, total);
        }
    }

    writer
        .flush()
        .await
        .map_err(|e| AppError::io(format!("{}: {e}", messages.flush_failed)))?;
    drop(writer);

    if total > 0 && downloaded < total {
        return Err(AppError::download(format!(
            "{} 下载中断（{downloaded}/{total} 字节），再次点击可断点续传",
            messages.interrupted_label
        )));
    }

    // Verify before the bytes reach their final path: a corrupted or
    // tampered download is deleted, never installed.
    let verification = validate_part
        .map_or(Ok(()), |validate| validate(&part_path))
        .and_then(|()| match pinned {
            Some(asset) => verify_pinned_file(&part_path, asset),
            None => Ok(()),
        });
    if let Err(e) = verification {
        let _ = fs::remove_file(&part_path);
        let _ = fs::remove_file(&url_meta_path);
        return Err(e);
    }

    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    fs::rename(&part_path, dest_path)
        .map_err(|e| AppError::io(format!("{}: {e}", messages.save_failed)))?;
    let _ = fs::remove_file(&url_meta_path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_clamps_and_handles_unknown_total() {
        assert_eq!(percent(0, 0), 0);
        assert_eq!(percent(50, 0), 0);
        assert_eq!(percent(1, 4), 25);
        assert_eq!(percent(5, 4), 100);
    }

    #[test]
    fn guard_is_single_flight_and_releases_on_drop() {
        let flag = AtomicBool::new(false);
        {
            let _guard = DownloadGuard::try_acquire(&flag, "busy").unwrap();
            let err = DownloadGuard::try_acquire(&flag, "busy").unwrap_err();
            assert_eq!(err.code(), "download");
            assert_eq!(err.message(), "busy");
        }
        assert!(DownloadGuard::try_acquire(&flag, "busy").is_ok());
    }

    #[test]
    fn atomic_progress_throttles_by_percent() {
        let progress = AtomicProgress::new();
        assert_eq!(progress.add_chunk(10, 1000), Some((10, 1000, 1)));
        // Same percent: no emission.
        assert_eq!(progress.add_chunk(1, 1000), None);
        assert_eq!(progress.add_chunk(989, 1000), Some((1000, 1000, 100)));
    }

    #[test]
    fn labelled_messages_match_legacy_wording() {
        let m = DownloadMessages::for_label("llama.cpp 推理引擎");
        assert_eq!(m.send_failed, "下载 llama.cpp 推理引擎 失败");
        assert_eq!(
            m.html_error,
            "下载 llama.cpp 推理引擎 返回了 HTML 错误页面，请切换下载源重试"
        );
        assert_eq!(m.interrupted_label, "llama.cpp 推理引擎");
    }
}
