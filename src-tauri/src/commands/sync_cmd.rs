//! GitHub private-repo config sync.
//!
//! The full config (API keys decrypted in memory) is encrypted with a
//! user-chosen password ([`crate::sync_crypto`]: Argon2id +
//! AES-256-GCM) and stored as `snaptrans-config.json.enc` in a private
//! GitHub repository the user controls, via the Contents API with a
//! fine-grained PAT scoped to that one repository.
//!
//! Security invariants:
//! * The PAT and the encryption password never leave the machine
//!   except the PAT in the `Authorization` header to `api.github.com`.
//! * The uploaded plaintext deliberately excludes this machine's sync
//!   PAT and remembered password — each machine enters its own PAT,
//!   so a leaked sync password alone grants no GitHub access, and a
//!   leaked PAT alone cannot decrypt the config.
//! * Download never overwrites this machine's sync settings
//!   (repo / PAT / auto-pull / remembered password).
//! * Logs record only event names, error codes and the repo slug;
//!   never the PAT, password, plaintext or ciphertext.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use zeroize::Zeroize;

use super::config_cmd::apply_config;
use super::AppState;
use crate::config::{self, AppConfig, ProviderKind};
use crate::error::{AppError, AppResult};
use crate::logging;
use crate::providers::shared_http_client;
use crate::sync_crypto::{self, SyncCryptoError};

const SYNC_FILE_PATH: &str = "snaptrans-config.json.enc";
const GITHUB_API_BASE: &str = "https://api.github.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Minimum encryption-password length enforced on upload. The
/// ciphertext may live in git history forever, so a short password
/// is the weakest link of the whole scheme.
const MIN_PASSWORD_CHARS: usize = 8;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatus {
    pub repo: String,
    pub has_token: bool,
    pub auto_pull: bool,
    pub remember_password: bool,
    pub has_saved_password: bool,
    pub last_at: Option<i64>,
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Parses and validates a sync repository slug. Accepts `owner/repo`
/// plus the forms users actually paste: a full
/// `https://github.com/owner/repo` URL and/or a trailing `.git`.
/// The strict charset also makes the slug safe to embed in the API
/// URL without percent-encoding.
pub(crate) fn parse_sync_repo(input: &str) -> AppResult<(String, String)> {
    let mut slug = input.trim();
    for prefix in [
        "https://github.com/",
        "http://github.com/",
        "github.com/",
        "git@github.com:",
    ] {
        if let Some(rest) = slug.strip_prefix(prefix) {
            slug = rest;
            break;
        }
    }
    let slug = slug.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = slug.split('/');
    let (owner, repo) = match (parts.next(), parts.next(), parts.next()) {
        (Some(owner), Some(repo), None) => (owner, repo),
        _ => {
            return Err(AppError::config(
                "同步仓库格式不正确，请填写 owner/repo（例如 seerking/snaptrans-config）",
            ))
        }
    };
    let valid_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && part != "."
            && part != ".."
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !valid_part(owner) || !valid_part(repo) || owner.starts_with('-') || owner.ends_with('-') {
        return Err(AppError::config(
            "同步仓库格式不正确，请填写 owner/repo（例如 seerking/snaptrans-config）",
        ));
    }
    Ok((owner.to_string(), repo.to_string()))
}

fn contents_url(owner: &str, repo: &str) -> String {
    format!("{GITHUB_API_BASE}/repos/{owner}/{repo}/contents/{SYNC_FILE_PATH}")
}

/// Snapshot of the sync-relevant settings, taken under the config
/// lock so no lock is ever held across a network await.
struct SyncSettings {
    owner: String,
    repo: String,
    token: String,
}

fn sync_settings(cfg: &AppConfig) -> AppResult<SyncSettings> {
    if cfg.sync_repo.trim().is_empty() {
        return Err(AppError::config(
            "请先在「配置同步」中填写 GitHub 私有仓库（owner/repo）",
        ));
    }
    let (owner, repo) = parse_sync_repo(&cfg.sync_repo)?;
    if cfg.sync_token.trim().is_empty() {
        return Err(AppError::auth(
            "请先在「配置同步」中填写 GitHub Token（PAT）",
        ));
    }
    Ok(SyncSettings {
        owner,
        repo,
        token: cfg.sync_token.trim().to_string(),
    })
}

fn github_request(method: reqwest::Method, url: &str, token: &str) -> reqwest::RequestBuilder {
    shared_http_client()
        .request(method, url)
        .timeout(REQUEST_TIMEOUT)
        .bearer_auth(token)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
}

/// Maps a non-success GitHub status to a user-actionable error.
/// Response bodies are never echoed (they add nothing the status
/// doesn't say, and must not become a leak channel).
fn github_status_error(status: reqwest::StatusCode, rate_limited: bool) -> AppError {
    match status.as_u16() {
        401 => AppError::auth("GitHub Token 无效或已过期，请重新生成 PAT 后填入"),
        403 if rate_limited => {
            AppError::network("GitHub 接口请求过于频繁（限流），请稍后再试")
        }
        403 => AppError::auth(
            "GitHub Token 权限不足：请确认 PAT 已授权该私有仓库的 Contents 读写权限",
        ),
        404 => AppError::config(
            "找不到同步仓库或文件：请确认仓库名正确、仓库已创建，且 PAT 已授权该仓库",
        ),
        409 => AppError::config(
            "远端配置已被其他设备更新（版本冲突），请先点「下载到本机」再重新上传",
        ),
        422 => AppError::config(
            "GitHub 拒绝了本次同步（422），远端文件可能已被其他设备更新，请先点「下载到本机」后重试",
        ),
        code => AppError::network(format!("GitHub 接口返回异常状态（{code}），请稍后重试")),
    }
}

fn is_rate_limited(resp: &reqwest::Response) -> bool {
    resp.headers()
        .get("x-ratelimit-remaining")
        .and_then(|v| v.to_str().ok())
        == Some("0")
}

async fn send(req: reqwest::RequestBuilder) -> AppResult<reqwest::Response> {
    req.send().await.map_err(|e| {
        if e.is_timeout() {
            AppError::network("连接 GitHub 超时，请检查网络或代理后重试")
        } else if e.is_connect() {
            AppError::network("无法连接 GitHub，请检查网络或代理后重试")
        } else {
            // reqwest error strings can embed the URL; keep only the kind.
            AppError::network("GitHub 请求失败，请检查网络或代理后重试")
        }
    })
}

/// GETs the sync file. `Ok(None)` = file does not exist yet (404 on
/// the contents endpoint); other failures are mapped errors. Note
/// GitHub also returns 404 when the PAT cannot see the repo at all,
/// which the upload path surfaces on its PUT.
async fn fetch_remote_file(settings: &SyncSettings) -> AppResult<Option<serde_json::Value>> {
    let resp = send(github_request(
        reqwest::Method::GET,
        &contents_url(&settings.owner, &settings.repo),
        &settings.token,
    ))
    .await?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(github_status_error(status, is_rate_limited(&resp)));
    }
    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|_| AppError::network("GitHub 返回的数据无法解析，请稍后重试"))?;
    Ok(Some(body))
}

/// Builds the plaintext that gets encrypted for upload: the complete
/// config with in-memory (decrypted) API keys, minus this machine's
/// sync PAT / remembered password (see module docs).
fn build_upload_plaintext(cfg: &AppConfig, last_at: i64) -> AppResult<Vec<u8>> {
    let mut upload = cfg.clone();
    upload.sync_token.clear();
    upload.has_sync_token = false;
    upload.sync_password.clear();
    upload.has_sync_password = false;
    upload.sync_last_at = Some(last_at);
    serde_json::to_vec(&upload).map_err(|e| AppError::internal(format!("序列化配置失败：{e}")))
}

/// Validates a decrypted config and merges it with this machine's
/// sync settings (which always win). Pure function, unit-tested.
fn prepare_downloaded_config(
    mut downloaded: AppConfig,
    local: &AppConfig,
    last_at: i64,
) -> AppResult<AppConfig> {
    if downloaded.providers.is_empty() {
        return Err(AppError::config(
            "远端同步文件中的配置不完整（没有翻译引擎），已取消下载以免覆盖本机配置",
        ));
    }
    if downloaded.shortcuts.screenshot.trim().is_empty()
        || downloaded.shortcuts.selection.trim().is_empty()
        || downloaded.shortcuts.toggle_window.trim().is_empty()
    {
        return Err(AppError::config(
            "远端同步文件中的配置不完整（快捷键为空），已取消下载以免覆盖本机配置",
        ));
    }
    if !downloaded
        .providers
        .iter()
        .any(|p| p.kind == ProviderKind::LocalHunyuan)
    {
        downloaded
            .providers
            .insert(0, config::default_hunyuan_provider());
    }
    if !downloaded
        .providers
        .iter()
        .any(|p| p.id == downloaded.active_provider_id)
    {
        downloaded.active_provider_id = downloaded
            .providers
            .iter()
            .find(|p| p.enabled)
            .or_else(|| downloaded.providers.first())
            .map(|p| p.id.clone())
            .unwrap_or_default();
    }
    // This machine's sync settings are never overwritten by a download.
    downloaded.sync_repo = local.sync_repo.clone();
    downloaded.sync_token = local.sync_token.clone();
    downloaded.has_sync_token = !downloaded.sync_token.trim().is_empty();
    downloaded.sync_auto_pull = local.sync_auto_pull;
    downloaded.sync_remember_password = local.sync_remember_password;
    downloaded.sync_password = local.sync_password.clone();
    downloaded.has_sync_password = !downloaded.sync_password.trim().is_empty();
    downloaded.sync_last_at = Some(last_at);
    // Recompute has_* flags from the actual secret values.
    downloaded.has_ocr_remote_key = !downloaded.ocr_remote_key.trim().is_empty();
    for p in &mut downloaded.providers {
        p.has_api_key = !p.api_key.trim().is_empty();
    }
    Ok(downloaded)
}

/// After a successful manual sync, honor the remember-password
/// opt-in: store the just-used password (DPAPI on save) or forget
/// any previously saved one.
fn apply_remember_password(cfg: &mut AppConfig, password: &str) {
    if cfg.sync_remember_password {
        cfg.sync_password = password.to_string();
    } else {
        cfg.sync_password.clear();
    }
    cfg.has_sync_password = !cfg.sync_password.trim().is_empty();
}

fn map_crypto_error(err: SyncCryptoError) -> AppError {
    match err {
        SyncCryptoError::WrongPasswordOrTampered => AppError::auth(err.to_string()),
        SyncCryptoError::EmptyPassword
        | SyncCryptoError::UnsupportedVersion(_)
        | SyncCryptoError::InvalidFormat(_) => AppError::config(err.to_string()),
        SyncCryptoError::Crypto(_) => AppError::internal(err.to_string()),
    }
}

fn snapshot_config(state: &AppState) -> AppResult<AppConfig> {
    state
        .config
        .lock()
        .map(|cfg| cfg.clone())
        .map_err(|e| AppError::internal(format!("读取配置锁失败：{e}")))
}

/// Core upload, shared by the command (and unit-testable pieces
/// above). Returns the sanitized config for the frontend.
async fn do_upload(app: &AppHandle, state: &AppState, password: &str) -> AppResult<AppConfig> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AppError::config(format!(
            "加密密码至少需要 {MIN_PASSWORD_CHARS} 位，请设置一个更长的密码（忘记密码将无法恢复远端配置）"
        )));
    }
    let cfg = snapshot_config(state)?;
    let settings = sync_settings(&cfg)?;
    let last_at = now_epoch_ms();
    let mut plaintext = build_upload_plaintext(&cfg, last_at)?;

    // Argon2id is deliberately slow; keep it off the async workers.
    let password_owned = password.to_string();
    let envelope = tauri::async_runtime::spawn_blocking(move || {
        let result = sync_crypto::encrypt_config(&plaintext, &password_owned);
        plaintext.zeroize();
        result
    })
    .await
    .map_err(|e| AppError::internal(format!("加密任务异常：{e}")))?
    .map_err(map_crypto_error)?;

    // Optimistic locking: PUT with the current blob sha (if any), so
    // a concurrent upload from another machine yields 409 instead of
    // silently clobbering it.
    let existing = fetch_remote_file(&settings).await?;
    let sha = existing
        .as_ref()
        .and_then(|body| body.get("sha"))
        .and_then(|sha| sha.as_str())
        .map(|sha| sha.to_string());
    let mut payload = serde_json::json!({
        "message": "SnapTrans 配置同步",
        "content": BASE64.encode(envelope.as_bytes()),
    });
    if let Some(sha) = sha {
        payload["sha"] = serde_json::Value::String(sha);
    }
    let resp = send(
        github_request(
            reqwest::Method::PUT,
            &contents_url(&settings.owner, &settings.repo),
            &settings.token,
        )
        .json(&payload),
    )
    .await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(github_status_error(status, is_rate_limited(&resp)));
    }

    // Persist last-sync time (+ remembered password) locally. Go
    // through apply_config so disk and in-memory state stay in sync
    // even if other settings changed while the upload was in flight:
    // re-read the current config and patch only the sync fields.
    let mut current = snapshot_config(state)?;
    current.sync_last_at = Some(last_at);
    apply_remember_password(&mut current, password);
    apply_config(app, state, current.clone()).map_err(AppError::internal)?;
    logging::info(
        "sync.upload_ok",
        &[("repo", &format!("{}/{}", settings.owner, settings.repo))],
    );
    Ok(config::sanitize_for_frontend(&current))
}

/// Core download, shared by the command and startup auto-pull.
async fn do_download(app: &AppHandle, state: &AppState, password: &str) -> AppResult<AppConfig> {
    if password.trim().is_empty() {
        return Err(AppError::config("请输入加密密码"));
    }
    let local = snapshot_config(state)?;
    let settings = sync_settings(&local)?;

    let body = fetch_remote_file(&settings).await?.ok_or_else(|| {
        AppError::config(
            "远端仓库中还没有同步文件（或 PAT 无权访问该仓库）：请先在另一台电脑上点「上传到 GitHub」，并确认 PAT 已授权该仓库",
        )
    })?;
    if body.get("encoding").and_then(|e| e.as_str()) != Some("base64") {
        return Err(AppError::config(
            "远端同步文件编码异常，已取消下载以免覆盖本机配置",
        ));
    }
    let encoded = body
        .get("content")
        .and_then(|c| c.as_str())
        .ok_or_else(|| AppError::config("远端同步文件内容为空，已取消下载"))?;
    // GitHub wraps base64 content with newlines.
    let compact: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
    let envelope_bytes = BASE64
        .decode(compact.as_bytes())
        .map_err(|_| AppError::config("远端同步文件不是有效的 base64，已取消下载"))?;
    let envelope = String::from_utf8(envelope_bytes)
        .map_err(|_| AppError::config("远端同步文件不是有效的文本，已取消下载"))?;

    let password_owned = password.to_string();
    let mut plaintext = tauri::async_runtime::spawn_blocking(move || {
        sync_crypto::decrypt_config(&envelope, &password_owned)
    })
    .await
    .map_err(|e| AppError::internal(format!("解密任务异常：{e}")))?
    .map_err(map_crypto_error)?;

    let downloaded: AppConfig = serde_json::from_slice(&plaintext).map_err(|_| {
        AppError::config("解密后的内容不是有效的 SnapTrans 配置，已取消下载以免覆盖本机配置")
    })?;
    plaintext.zeroize();

    // Re-read local config: sync settings may have changed in flight,
    // and the merge must preserve the *current* local values.
    let local_now = snapshot_config(state)?;
    let mut merged = prepare_downloaded_config(downloaded, &local_now, now_epoch_ms())?;
    apply_remember_password(&mut merged, password);
    apply_config(app, state, merged.clone()).map_err(AppError::internal)?;
    logging::info(
        "sync.download_ok",
        &[("repo", &format!("{}/{}", settings.owner, settings.repo))],
    );
    Ok(config::sanitize_for_frontend(&merged))
}

#[tauri::command]
pub async fn sync_upload(
    app: AppHandle,
    state: State<'_, AppState>,
    password: String,
) -> AppResult<AppConfig> {
    let result = do_upload(&app, &state, &password).await;
    if let Err(err) = &result {
        logging::log_app_error("sync.upload_failed", err, &[]);
    }
    result
}

#[tauri::command]
pub async fn sync_download(
    app: AppHandle,
    state: State<'_, AppState>,
    password: String,
) -> AppResult<AppConfig> {
    let result = do_download(&app, &state, &password).await;
    match &result {
        Ok(cfg) => {
            // Refresh every window (settings + translator) at once.
            let _ = app.emit("config:updated", cfg.clone());
        }
        Err(err) => logging::log_app_error("sync.download_failed", err, &[]),
    }
    result
}

#[tauri::command]
pub fn sync_status(state: State<'_, AppState>) -> AppResult<SyncStatus> {
    let cfg = snapshot_config(&state)?;
    Ok(SyncStatus {
        repo: cfg.sync_repo.clone(),
        has_token: !cfg.sync_token.trim().is_empty(),
        auto_pull: cfg.sync_auto_pull,
        remember_password: cfg.sync_remember_password,
        has_saved_password: !cfg.sync_password.trim().is_empty(),
        last_at: cfg.sync_last_at,
    })
}

/// Startup auto-pull: only when the user opted into both auto-pull
/// and remembering the password, and repo + PAT + saved password are
/// all present. Runs in the background; failures are logged by error
/// code only and never shown as a popup.
pub fn spawn_sync_auto_pull(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let (enabled, password) = {
            let state = app.state::<AppState>();
            let snapshot = state.config.lock().map(|cfg| {
                (
                    cfg.sync_auto_pull
                        && cfg.sync_remember_password
                        && !cfg.sync_repo.trim().is_empty()
                        && !cfg.sync_token.trim().is_empty()
                        && !cfg.sync_password.is_empty(),
                    cfg.sync_password.clone(),
                )
            });
            snapshot.unwrap_or((false, String::new()))
        };
        if !enabled {
            return;
        }
        let state = app.state::<AppState>();
        match do_download(&app, &state, &password).await {
            Ok(cfg) => {
                let _ = app.emit("config:updated", cfg);
                logging::info("sync.auto_pull_ok", &[]);
            }
            Err(err) => logging::log_app_error("sync.auto_pull_failed", &err, &[]),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_repo_accepts_slug_and_pasted_urls() {
        assert_eq!(
            parse_sync_repo("seerking/snaptrans-config").unwrap(),
            ("seerking".into(), "snaptrans-config".into())
        );
        assert_eq!(
            parse_sync_repo("  https://github.com/seerking/snaptrans-config.git ").unwrap(),
            ("seerking".into(), "snaptrans-config".into())
        );
        assert_eq!(
            parse_sync_repo("github.com/seerking/snaptrans-config/").unwrap(),
            ("seerking".into(), "snaptrans-config".into())
        );
    }

    #[test]
    fn parse_repo_rejects_garbage() {
        for bad in [
            "",
            "only-owner",
            "a/b/c",
            "owner/re po",
            "../etc",
            "owner/..",
            "-owner/repo",
            "owner/repo?x=1",
            "https://example.com/owner/repo",
        ] {
            assert!(parse_sync_repo(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn upload_plaintext_excludes_sync_secrets_but_keeps_api_keys() {
        let mut cfg = AppConfig::default();
        cfg.providers[1].api_key = "sk-real-key".into();
        cfg.sync_repo = "seerking/snaptrans-config".into();
        cfg.sync_token = "github_pat_secret".into();
        cfg.sync_password = "remembered-password".into();
        let plaintext = build_upload_plaintext(&cfg, 123).unwrap();
        let text = String::from_utf8(plaintext).unwrap();
        assert!(text.contains("sk-real-key"));
        assert!(!text.contains("github_pat_secret"));
        assert!(!text.contains("remembered-password"));
        let parsed: AppConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed.sync_last_at, Some(123));
        assert!(parsed.sync_token.is_empty());
    }

    #[test]
    fn download_preserves_local_sync_settings() {
        let mut downloaded = AppConfig::default();
        downloaded.providers[1].api_key = "sk-from-remote".into();
        downloaded.sync_repo = "other/repo".into();
        downloaded.sync_token = "remote-token".into();
        downloaded.sync_auto_pull = true;
        downloaded.sync_password = "remote-password".into();

        let mut local = AppConfig::default();
        local.sync_repo = "seerking/snaptrans-config".into();
        local.sync_token = "local-token".into();
        local.sync_auto_pull = false;
        local.sync_remember_password = true;
        local.sync_password = "local-password".into();

        let merged = prepare_downloaded_config(downloaded, &local, 999).unwrap();
        assert_eq!(merged.providers[1].api_key, "sk-from-remote");
        assert!(merged.providers[1].has_api_key);
        assert_eq!(merged.sync_repo, "seerking/snaptrans-config");
        assert_eq!(merged.sync_token, "local-token");
        assert!(!merged.sync_auto_pull);
        assert!(merged.sync_remember_password);
        assert_eq!(merged.sync_password, "local-password");
        assert_eq!(merged.sync_last_at, Some(999));
    }

    #[test]
    fn download_rejects_incomplete_config() {
        let local = AppConfig::default();
        let mut downloaded = AppConfig::default();
        downloaded.providers.clear();
        assert!(prepare_downloaded_config(downloaded, &local, 0).is_err());

        let mut downloaded = AppConfig::default();
        downloaded.shortcuts.screenshot.clear();
        assert!(prepare_downloaded_config(downloaded, &local, 0).is_err());
    }

    #[test]
    fn download_repairs_missing_hunyuan_and_active_provider() {
        let local = AppConfig::default();
        let mut downloaded = AppConfig::default();
        downloaded
            .providers
            .retain(|p| p.kind != ProviderKind::LocalHunyuan);
        downloaded.active_provider_id = "no-such-provider".into();
        let merged = prepare_downloaded_config(downloaded, &local, 0).unwrap();
        assert!(merged
            .providers
            .iter()
            .any(|p| p.kind == ProviderKind::LocalHunyuan));
        assert!(merged
            .providers
            .iter()
            .any(|p| p.id == merged.active_provider_id));
    }

    #[test]
    fn remember_password_opt_in_and_out() {
        let mut cfg = AppConfig::default();
        cfg.sync_password = "old".into();
        apply_remember_password(&mut cfg, "new-password");
        assert!(cfg.sync_password.is_empty());
        assert!(!cfg.has_sync_password);

        cfg.sync_remember_password = true;
        apply_remember_password(&mut cfg, "new-password");
        assert_eq!(cfg.sync_password, "new-password");
        assert!(cfg.has_sync_password);
    }

    #[test]
    fn github_status_mapping() {
        use reqwest::StatusCode;
        assert_eq!(
            github_status_error(StatusCode::UNAUTHORIZED, false).code(),
            "auth"
        );
        assert_eq!(
            github_status_error(StatusCode::FORBIDDEN, false).code(),
            "auth"
        );
        assert_eq!(
            github_status_error(StatusCode::FORBIDDEN, true).code(),
            "network"
        );
        let conflict = github_status_error(StatusCode::CONFLICT, false);
        assert!(conflict.message().contains("下载到本机"), "{conflict}");
        assert_eq!(
            github_status_error(StatusCode::INTERNAL_SERVER_ERROR, false).code(),
            "network"
        );
    }
}
