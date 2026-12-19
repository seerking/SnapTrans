//! Local rolling file log + diagnostics helpers.
//!
//! Privacy is the design constraint, not an afterthought:
//!
//! * Callers log *events* with small structured fields (error `code`,
//!   engine/provider kind, endpoint **host**, byte counts, elapsed ms).
//!   Source text, translations, screenshots and API keys must never be
//!   passed in — and if a future caller does so by mistake, the
//!   sanitizer below redacts sensitive field names and credential-shaped
//!   values before anything reaches disk.
//! * Logs stay on the user's machine under `<app_data_dir>/logs/`.
//!   Nothing is uploaded; the only way out is the user explicitly
//!   exporting a diagnostics report from Settings.
//! * Rotation: `snaptrans.log` rolls at 1 MiB into `snaptrans.log.1`
//!   … `snaptrans.log.4` (5 files total); rotated files older than
//!   7 days are pruned on startup/rotation.
//!
//! Timestamps are UTC (`…Z`) so no timezone database is needed.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::AppError;

pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Current file plus rotated `.1` … `.(KEEP_FILES - 1)`.
pub const KEEP_FILES: usize = 5;
pub const MAX_ROTATED_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const LOG_FILE_NAME: &str = "snaptrans.log";
const MAX_FIELD_CHARS: usize = 200;
const REDACTED: &str = "[redacted]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

struct Logger {
    dir: PathBuf,
    max_bytes: u64,
    keep: usize,
}

impl Logger {
    fn current_path(&self) -> PathBuf {
        self.dir.join(LOG_FILE_NAME)
    }

    fn write_line(&self, line: &str) {
        if fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let path = self.current_path();
        let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size > 0 && size + line.len() as u64 > self.max_bytes {
            rotate_files(&self.dir, self.keep);
            prune_old_rotated(&self.dir, self.keep, SystemTime::now());
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            let _ = file.write_all(line.as_bytes());
            let _ = file.write_all(b"\n");
        }
    }
}

fn rotated_path(dir: &Path, index: usize) -> PathBuf {
    dir.join(format!("{LOG_FILE_NAME}.{index}"))
}

/// Shifts `snaptrans.log` → `.1` → `.2` …, dropping the oldest.
fn rotate_files(dir: &Path, keep: usize) {
    if keep < 2 {
        let _ = fs::remove_file(dir.join(LOG_FILE_NAME));
        return;
    }
    let _ = fs::remove_file(rotated_path(dir, keep - 1));
    for index in (1..keep - 1).rev() {
        let _ = fs::rename(rotated_path(dir, index), rotated_path(dir, index + 1));
    }
    let _ = fs::rename(dir.join(LOG_FILE_NAME), rotated_path(dir, 1));
}

/// Deletes rotated files older than [`MAX_ROTATED_AGE`]. The current
/// file is governed by size only, so the last crash log survives even
/// if the user comes back to export it more than a week later.
fn prune_old_rotated(dir: &Path, keep: usize, now: SystemTime) {
    for index in 1..keep {
        let path = rotated_path(dir, index);
        let expired = fs::metadata(&path)
            .and_then(|m| m.modified())
            .map(|modified| {
                now.duration_since(modified)
                    .map(|age| age > MAX_ROTATED_AGE)
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if expired {
            let _ = fs::remove_file(&path);
        }
    }
}

static LOGGER: OnceLock<Mutex<Option<Logger>>> = OnceLock::new();
/// Kept separately so the panic hook can find the directory without
/// taking the logger lock (the panicking thread may already hold it).
static LOG_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static PANIC_HOOK: Once = Once::new();

fn logger_slot() -> &'static Mutex<Option<Logger>> {
    LOGGER.get_or_init(|| Mutex::new(None))
}

fn log_dir_slot() -> &'static Mutex<Option<PathBuf>> {
    LOG_DIR.get_or_init(|| Mutex::new(None))
}

/// Points the logger at `dir` (created if needed), prunes expired
/// rotated files and installs the panic hook on first call. Safe to
/// call again with the authoritative app-data path after an early
/// best-effort init.
pub fn init(dir: PathBuf) {
    let _ = fs::create_dir_all(&dir);
    prune_old_rotated(&dir, KEEP_FILES, SystemTime::now());
    if let Ok(mut slot) = log_dir_slot().lock() {
        *slot = Some(dir.clone());
    }
    if let Ok(mut slot) = logger_slot().lock() {
        *slot = Some(Logger {
            dir,
            max_bytes: MAX_FILE_BYTES,
            keep: KEEP_FILES,
        });
    }
    install_panic_hook();
}

/// Best-effort log directory before Tauri resolves the real app-data
/// dir, so even a panic during builder/setup lands in the same place
/// on Windows (`%APPDATA%\<identifier>\logs`, matching Tauri's
/// `app_data_dir`). `None` elsewhere; `setup` inits the real path.
pub fn default_log_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|appdata| {
            PathBuf::from(appdata)
                .join("com.seerking.snaptrans")
                .join("logs")
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

pub fn log_dir() -> Option<PathBuf> {
    log_dir_slot().lock().ok().and_then(|slot| slot.clone())
}

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // Release builds use panic=abort: this hook is the last
            // chance to persist anything, so write synchronously and
            // fsync, bypassing the logger mutex entirely.
            if let Some(dir) = log_dir() {
                let payload = info
                    .payload()
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| info.payload().downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown panic payload".to_string());
                let location = info
                    .location()
                    .map(|loc| format!("{}:{}", loc.file(), loc.line()))
                    .unwrap_or_else(|| "unknown".to_string());
                let thread = std::thread::current()
                    .name()
                    .unwrap_or("unnamed")
                    .to_string();
                let line = format_panic_line(&payload, &location, &thread);
                let _ = fs::create_dir_all(&dir);
                let path = dir.join(LOG_FILE_NAME);
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if size > MAX_FILE_BYTES {
                    rotate_files(&dir, KEEP_FILES);
                }
                if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
                    let _ = file.write_all(line.as_bytes());
                    let _ = file.write_all(b"\n");
                    let _ = file.sync_all();
                }
            }
            previous(info);
        }));
    });
}

fn format_panic_line(payload: &str, location: &str, thread: &str) -> String {
    // Panic messages are code strings, but they can interpolate paths
    // or user data; scrub + truncate like any other field value.
    format_line(
        Level::Error,
        "app.panic",
        &[
            ("thread", thread),
            ("location", location),
            ("message", payload),
        ],
        SystemTime::now(),
    )
}

/// Writes one structured event. `fields` values are sanitized (see
/// module docs); pass only codes, kinds, hosts, counts and timings.
pub fn log(level: Level, event: &str, fields: &[(&str, &str)]) {
    let line = format_line(level, event, fields, SystemTime::now());
    if let Ok(slot) = logger_slot().lock() {
        if let Some(logger) = slot.as_ref() {
            logger.write_line(&line);
        }
    }
}

pub fn info(event: &str, fields: &[(&str, &str)]) {
    log(Level::Info, event, fields);
}

pub fn warn(event: &str, fields: &[(&str, &str)]) {
    log(Level::Warn, event, fields);
}

pub fn error(event: &str, fields: &[(&str, &str)]) {
    log(Level::Error, event, fields);
}

/// Logs an [`AppError`] by category `code` only. The user-facing
/// message is deliberately *not* logged: provider/OCR messages can
/// embed response snippets, and the code is what triage needs.
pub fn log_app_error(event: &str, err: &AppError, fields: &[(&str, &str)]) {
    let mut all: Vec<(&str, &str)> = Vec::with_capacity(fields.len() + 1);
    all.push(("code", err.code()));
    all.extend_from_slice(fields);
    log(Level::Error, event, &all);
}

/// Last `max_bytes` of log content, oldest rotated file first.
/// Re-scrubbed on the way out as defense in depth for diagnostics
/// export (lines were already sanitized when written).
pub fn recent_log_tail(max_bytes: usize) -> String {
    let Some(dir) = log_dir() else {
        return String::new();
    };
    let mut combined = String::new();
    for index in (1..KEEP_FILES).rev() {
        if let Ok(text) = fs::read_to_string(rotated_path(&dir, index)) {
            combined.push_str(&text);
        }
    }
    if let Ok(text) = fs::read_to_string(dir.join(LOG_FILE_NAME)) {
        combined.push_str(&text);
    }
    let tail = if combined.len() > max_bytes {
        let mut start = combined.len() - max_bytes;
        while start < combined.len() && !combined.is_char_boundary(start) {
            start += 1;
        }
        // Start at a line boundary so the report doesn't open mid-line.
        match combined[start..].find('\n') {
            Some(offset) => &combined[start + offset + 1..],
            None => &combined[start..],
        }
    } else {
        &combined
    };
    scrub_text(tail)
}

fn format_line(level: Level, event: &str, fields: &[(&str, &str)], now: SystemTime) -> String {
    let mut line = format!(
        "{} {} {}",
        format_timestamp(now),
        level.as_str(),
        sanitize_event(event)
    );
    for (key, value) in fields {
        let key = sanitize_key(key);
        let value = if is_sensitive_key(&key) {
            REDACTED.to_string()
        } else {
            scrub_value(value)
        };
        line.push(' ');
        line.push_str(&key);
        line.push('=');
        if value.is_empty()
            || value
                .chars()
                .any(|c| c.is_whitespace() || c == '"' || c == '=')
        {
            line.push('"');
            for c in value.chars() {
                if c == '"' || c == '\\' {
                    line.push('\\');
                }
                line.push(c);
            }
            line.push('"');
        } else {
            line.push_str(&value);
        }
    }
    line
}

fn sanitize_event(event: &str) -> String {
    let cleaned: String = event
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "event".to_string()
    } else {
        cleaned
    }
}

fn sanitize_key(key: &str) -> String {
    let cleaned: String = key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "field".to_string()
    } else {
        cleaned
    }
}

/// Field names that must never reach disk, whatever the caller passes.
/// Exact-name allowlist first: `has_api_key` (a boolean) and
/// `source_lang` are safe and useful, while `api_key` / `source_text`
/// are not.
fn is_sensitive_key(key: &str) -> bool {
    const ALLOWED: &[&str] = &[
        "has_api_key",
        "has_ocr_remote_key",
        "has_sync_token",
        "has_sync_password",
        "source_lang",
        "target_lang",
        "content_length",
        "content_type",
    ];
    if ALLOWED.contains(&key) {
        return false;
    }
    const SENSITIVE: &[&str] = &[
        "api_key",
        "apikey",
        "token",
        "secret",
        "password",
        "authorization",
        "auth_key",
        "credential",
        "text",
        "source",
        "translation",
        "translated",
        "content",
        "prompt",
        "image",
        "screenshot",
        "base64",
        "clipboard",
        "input",
        "output",
        "body",
        "payload",
        "key",
    ];
    SENSITIVE.iter().any(|needle| key.contains(needle))
}

/// Scrubs one field value: credential-shaped tokens are redacted,
/// control characters flattened, length capped.
pub fn scrub_value(value: &str) -> String {
    let scrubbed = scrub_tokens(value);
    let flattened: String = scrubbed
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = flattened.trim();
    if trimmed.chars().count() > MAX_FIELD_CHARS {
        let truncated: String = trimmed.chars().take(MAX_FIELD_CHARS).collect();
        format!("{truncated}…")
    } else {
        trimmed.to_string()
    }
}

/// Applies credential redaction to multi-line text (diagnostics
/// report assembly) without flattening or truncating it.
pub fn scrub_text(text: &str) -> String {
    text.lines()
        .map(scrub_tokens)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Redacts credential-shaped substrings wherever they appear:
/// `Bearer …`, `DeepL-Auth-Key …`, `sk-…`, `dpapi:…`, GitHub PATs
/// (`github_pat_…`, `ghp_…`, …), `key=value`
/// pairs, URL userinfo/query, and long base64/hex blobs (screenshot
/// or key material). Ordinary words, model names and hosts survive.
fn scrub_tokens(value: &str) -> String {
    let mut out = value.to_string();
    for marker in [
        "bearer ",
        "deepl-auth-key ",
        "dpapi:",
        "sk-",
        "github_pat_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
    ] {
        out = redact_after_marker(&out, marker);
    }
    for marker in [
        "api_key=",
        "apikey=",
        "api-key=",
        "token=",
        "secret=",
        "password=",
        "key=",
    ] {
        out = redact_after_marker(&out, marker);
    }
    out = redact_url_secrets(&out);
    redact_long_blobs(&out)
}

/// Replaces the token following each case-insensitive `marker`
/// occurrence with `[redacted]`. The marker itself is kept so the
/// log still shows *what kind* of credential was present.
fn redact_after_marker(value: &str, marker: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let mut out = String::with_capacity(value.len());
    let mut cursor = 0;
    while let Some(found) = lower[cursor..].find(marker) {
        let token_start = cursor + found + marker.len();
        out.push_str(&value[cursor..token_start]);
        let token_len = value[token_start..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '&' | ',' | ';'))
            .map(|c| c.len_utf8())
            .sum::<usize>();
        if token_len > 0 {
            out.push_str(REDACTED);
        }
        cursor = token_start + token_len;
    }
    out.push_str(&value[cursor..]);
    out
}

/// Strips `user:pass@` userinfo and `?…` query strings from URLs —
/// endpoints are logged by host only (see [`endpoint_host`]), this is
/// the safety net for values that slip through whole.
fn redact_url_secrets(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(scheme_end) = rest.find("://") {
        let after_scheme = &rest[scheme_end + 3..];
        let authority_end = after_scheme
            .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | '\'') || c.is_whitespace())
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        out.push_str(&rest[..scheme_end + 3]);
        match authority.rfind('@') {
            Some(at) => {
                out.push_str(REDACTED);
                out.push('@');
                out.push_str(&authority[at + 1..]);
            }
            None => out.push_str(authority),
        }
        rest = &after_scheme[authority_end..];
        // Drop a query string attached to this URL token.
        if let Some(query_start) = rest.find('?') {
            let before_query = &rest[..query_start];
            if !before_query.chars().any(|c| c.is_whitespace()) {
                let query_len = rest[query_start..]
                    .chars()
                    .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
                    .map(|c| c.len_utf8())
                    .sum::<usize>();
                out.push_str(before_query);
                out.push_str("?[redacted]");
                rest = &rest[query_start + query_len..];
                continue;
            }
        }
        break;
    }
    out.push_str(rest);
    out
}

/// Redacts runs of ≥64 base64/hex characters (API keys, DPAPI blobs,
/// screenshot base64). File names, versions and UUIDs are shorter or
/// contain separators that break the run.
fn redact_long_blobs(value: &str) -> String {
    let is_blob_char =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-');
    let mut out = String::with_capacity(value.len());
    let mut run = String::new();
    for c in value.chars() {
        if is_blob_char(c) {
            run.push(c);
        } else {
            if run.chars().count() >= 64 {
                out.push_str(REDACTED);
            } else {
                out.push_str(&run);
            }
            run.clear();
            out.push(c);
        }
    }
    if run.chars().count() >= 64 {
        out.push_str(REDACTED);
    } else {
        out.push_str(&run);
    }
    out
}

/// Host (with port) of an endpoint URL, for logging/diagnostics.
/// Never returns userinfo, path or query. `local://hunyuan` yields
/// `hunyuan`; unparseable input yields `invalid`.
pub fn endpoint_host(url: &str) -> String {
    let trimmed = url.trim();
    let after_scheme = match trimmed.split_once("://") {
        Some((_, rest)) => rest,
        None => trimmed,
    };
    let authority = after_scheme
        .split(|c: char| matches!(c, '/' | '?' | '#'))
        .next()
        .unwrap_or("");
    let host_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    let host_port = host_port.trim();
    if host_port.is_empty()
        || host_port
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        "invalid".to_string()
    } else {
        scrub_value(host_port)
    }
}

/// `2026-12-19T01:36:25.123Z` (UTC) without a date/time dependency.
pub fn format_timestamp(now: SystemTime) -> String {
    let (year, month, day, hour, minute, second, millis) = civil_utc(now);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// `20261219-013625` (UTC) for diagnostics file names.
pub fn filename_timestamp(now: SystemTime) -> String {
    let (year, month, day, hour, minute, second, _) = civil_utc(now);
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

fn civil_utc(now: SystemTime) -> (i64, u32, u32, u32, u32, u32, u32) {
    let duration = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = duration.as_secs() as i64;
    let millis = duration.subsec_millis();
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    // Civil-from-days algorithm (Howard Hinnant), epoch 1970-01-01.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { y + 1 } else { y };
    (
        year,
        month,
        day,
        (day_secs / 3600) as u32,
        ((day_secs % 3600) / 60) as u32,
        (day_secs % 60) as u32,
        millis,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "snaptrans-logging-test-{}-{}-{}",
            std::process::id(),
            tag,
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sensitive_field_names_are_redacted() {
        let line = format_line(
            Level::Error,
            "provider.request_failed",
            &[
                ("code", "auth"),
                ("api_key", "sk-live-secret-value"),
                ("authorization", "Bearer abc123"),
                ("text", "这是原文内容"),
                ("translation", "this is the translation"),
                ("screenshot_base64", "iVBORw0KGgo"),
                ("has_api_key", "true"),
                ("has_sync_token", "true"),
                ("sync_token", "github_pat_should-not-appear"),
                ("sync_password", "sync-password-should-not-appear"),
                ("source_lang", "en"),
            ],
            UNIX_EPOCH,
        );
        assert!(line.contains("code=auth"), "{line}");
        assert!(line.contains("has_api_key=true"), "{line}");
        assert!(line.contains("has_sync_token=true"), "{line}");
        assert!(line.contains("source_lang=en"), "{line}");
        for leaked in [
            "sk-live-secret-value",
            "abc123",
            "这是原文内容",
            "this is the translation",
            "iVBORw0KGgo",
            "github_pat_should-not-appear",
            "sync-password-should-not-appear",
        ] {
            assert!(!line.contains(leaked), "leaked {leaked} in {line}");
        }
        assert_eq!(line.matches(REDACTED).count(), 7, "{line}");
    }

    #[test]
    fn credential_shaped_values_are_scrubbed() {
        assert_eq!(scrub_value("Bearer abc.def"), "Bearer [redacted]");
        assert_eq!(
            scrub_value("DeepL-Auth-Key xyz:fx"),
            "DeepL-Auth-Key [redacted]"
        );
        assert_eq!(
            scrub_value("key sk-proj-1234567890 end"),
            "key sk-[redacted] end"
        );
        assert_eq!(scrub_value("dpapi:AQAAANCMnd8BFdERjHo"), "dpapi:[redacted]");
        assert_eq!(
            scrub_value("pat github_pat_11ABCDEFG0aBcDeFg end"),
            "pat github_pat_[redacted] end"
        );
        assert_eq!(
            scrub_value("old ghp_abc123XYZ end"),
            "old ghp_[redacted] end"
        );
        assert_eq!(
            scrub_value("https://user:pass@api.example.com/v1?api_key=secret123"),
            "https://[redacted]@api.example.com/v1?[redacted]"
        );
        let blob = "A".repeat(88);
        assert_eq!(scrub_value(&format!("img {blob}")), "img [redacted]");
        // Ordinary values survive untouched.
        assert_eq!(scrub_value("gpt-4o-mini"), "gpt-4o-mini");
        assert_eq!(scrub_value("api.openai.com"), "api.openai.com");
        assert_eq!(scrub_value("HY-MT1.5-1.8B-Q4_K_M"), "HY-MT1.5-1.8B-Q4_K_M");
    }

    #[test]
    fn values_are_flattened_and_truncated() {
        let long = "word ".repeat(120);
        let scrubbed = scrub_value(&format!("a\nb\r\n{long}"));
        assert!(!scrubbed.contains('\n'));
        assert!(scrubbed.chars().count() <= MAX_FIELD_CHARS + 1);
        assert!(scrubbed.ends_with('…'));
    }

    #[test]
    fn endpoint_host_strips_everything_but_host() {
        assert_eq!(
            endpoint_host("https://api.openai.com/v1/chat/completions"),
            "api.openai.com"
        );
        assert_eq!(
            endpoint_host("https://user:pass@api.example.com:8443/v1?key=secret"),
            "api.example.com:8443"
        );
        assert_eq!(
            endpoint_host("http://127.0.0.1:11434/v1"),
            "127.0.0.1:11434"
        );
        assert_eq!(endpoint_host("local://hunyuan"), "hunyuan");
        assert_eq!(endpoint_host(""), "invalid");
        assert_eq!(endpoint_host("not a url"), "invalid");
    }

    #[test]
    fn rotation_keeps_bounded_files() {
        let dir = temp_dir("rotate");
        let logger = Logger {
            dir: dir.clone(),
            max_bytes: 64,
            keep: 3,
        };
        for i in 0..40 {
            logger.write_line(&format!("line-{i:02}-padding-padding-padding"));
        }
        assert!(dir.join(LOG_FILE_NAME).exists());
        assert!(rotated_path(&dir, 1).exists());
        assert!(rotated_path(&dir, 2).exists());
        assert!(!rotated_path(&dir, 3).exists());
        let current = fs::read_to_string(dir.join(LOG_FILE_NAME)).unwrap();
        assert!(current.contains("line-39"), "{current}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn written_log_never_contains_secrets() {
        let dir = temp_dir("secrets");
        let logger = Logger {
            dir: dir.clone(),
            max_bytes: MAX_FILE_BYTES,
            keep: KEEP_FILES,
        };
        logger.write_line(&format_line(
            Level::Error,
            "provider.request_failed",
            &[
                ("code", "auth"),
                ("api_key", "sk-should-not-appear"),
                ("note", "failed with Bearer should-not-appear either"),
            ],
            SystemTime::now(),
        ));
        let content = fs::read_to_string(dir.join(LOG_FILE_NAME)).unwrap();
        assert!(content.contains("code=auth"), "{content}");
        assert!(!content.contains("should-not-appear"), "{content}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn panic_line_is_scrubbed() {
        let line = format_panic_line("boom while using sk-secret-value", "src/lib.rs:42", "main");
        assert!(line.contains("app.panic"), "{line}");
        assert!(line.contains("location=src/lib.rs:42"), "{line}");
        assert!(!line.contains("sk-secret-value"), "{line}");
    }

    #[test]
    fn timestamp_formatting_utc() {
        assert_eq!(format_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        // 1_700_000_000 = 2023-11-14T22:13:20Z
        let t = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert_eq!(format_timestamp(t), "2023-11-14T22:13:20.000Z");
        assert_eq!(filename_timestamp(t), "20231114-221320");
        // Leap day: 2024-02-29T12:00:00Z = 1_709_208_000
        let leap = UNIX_EPOCH + Duration::from_secs(1_709_208_000);
        assert_eq!(format_timestamp(leap), "2024-02-29T12:00:00.000Z");
    }

    #[test]
    fn scrub_text_preserves_lines_but_redacts() {
        let text = "version: 0.7.12\napi_key: sk-secret-value\nmodel: gpt-4o-mini";
        let scrubbed = scrub_text(text);
        assert!(scrubbed.contains("version: 0.7.12"), "{scrubbed}");
        assert!(scrubbed.contains("model: gpt-4o-mini"), "{scrubbed}");
        assert!(!scrubbed.contains("sk-secret-value"), "{scrubbed}");
        assert_eq!(scrubbed.lines().count(), 3);
    }
}
