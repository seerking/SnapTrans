//! GitHub private-repo config sync.
//!
//! The full config (API keys decrypted in memory) is encrypted with a
//! user-chosen password ([`crate::sync_crypto`]: Argon2id +
//! AES-256-GCM) and stored as `yida-config.json.enc` in a private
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
use zeroize::Zeroizing;

use super::config_cmd::apply_config;
use super::AppState;
use crate::config::{self, AppConfig, ProviderKind};
use crate::error::{AppError, AppResult};
use crate::logging;
use crate::providers::shared_http_client;
use crate::sync_crypto::{self, SyncCryptoError};

const SYNC_FILE_PATH: &str = "yida-config.json.enc";
/// Pre-rename (SnapTrans) sync file name. Downloads fall back to it,
/// and uploads keep writing it when it is the file that already
/// exists, so mixed old/new installs keep syncing the same file.
const LEGACY_SYNC_FILE_PATH: &str = "snaptrans-config.json.enc";
/// Pre-rename default sync repository. When it already exists (and
/// the new-name repo does not), login keeps using it instead of
/// creating a second repo and orphaning the synced config.
const LEGACY_SYNC_REPO_NAME: &str = "snaptrans-config";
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
    pub github_login: String,
    pub github_avatar: String,
    pub auth_method: String,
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
                "同步仓库格式不正确，请填写 owner/repo（例如 seerking/yida-config）",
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
            "同步仓库格式不正确，请填写 owner/repo（例如 seerking/yida-config）",
        ));
    }
    Ok((owner.to_string(), repo.to_string()))
}

fn contents_url(owner: &str, repo: &str, path: &str) -> String {
    format!("{GITHUB_API_BASE}/repos/{owner}/{repo}/contents/{path}")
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
            "请先在「配置同步」中用 GitHub 登录，或填写手动 Token（PAT）",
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
        401 => AppError::auth("GitHub 登录已失效或 Token 无效，请重新登录或重新生成 PAT"),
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
async fn fetch_remote_file_at(
    settings: &SyncSettings,
    path: &str,
) -> AppResult<Option<serde_json::Value>> {
    let resp = send(github_request(
        reqwest::Method::GET,
        &contents_url(&settings.owner, &settings.repo, path),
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

/// Fetches the sync file, preferring the current name and falling
/// back to the pre-rename name. Returns the path that was found so
/// uploads update the same file old installs read.
async fn fetch_remote_file(
    settings: &SyncSettings,
) -> AppResult<Option<(&'static str, serde_json::Value)>> {
    if let Some(body) = fetch_remote_file_at(settings, SYNC_FILE_PATH).await? {
        return Ok(Some((SYNC_FILE_PATH, body)));
    }
    if let Some(body) = fetch_remote_file_at(settings, LEGACY_SYNC_FILE_PATH).await? {
        return Ok(Some((LEGACY_SYNC_FILE_PATH, body)));
    }
    Ok(None)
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
    upload.sync_github_login.clear();
    upload.sync_github_avatar.clear();
    upload.sync_auth_method.clear();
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
    downloaded.sync_github_login = local.sync_github_login.clone();
    downloaded.sync_github_avatar = local.sync_github_avatar.clone();
    downloaded.sync_auth_method = local.sync_auth_method.clone();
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
    let plaintext = Zeroizing::new(build_upload_plaintext(&cfg, last_at)?);

    // Argon2id is deliberately slow; keep it off the async workers.
    let password_owned = Zeroizing::new(password.to_string());
    let envelope = tauri::async_runtime::spawn_blocking(move || {
        sync_crypto::encrypt_config(&plaintext, &password_owned)
    })
    .await
    .map_err(|e| AppError::internal(format!("加密任务异常：{e}")))?
    .map_err(map_crypto_error)?;

    // Optimistic locking: PUT with the current blob sha (if any), so
    // a concurrent upload from another machine yields 409 instead of
    // silently clobbering it.
    let existing = fetch_remote_file(&settings).await?;
    let upload_path = existing
        .as_ref()
        .map(|(path, _)| *path)
        .unwrap_or(SYNC_FILE_PATH);
    let sha = existing
        .as_ref()
        .and_then(|(_, body)| body.get("sha"))
        .and_then(|sha| sha.as_str())
        .map(|sha| sha.to_string());
    let mut payload = serde_json::json!({
        "message": "Yida 配置同步",
        "content": BASE64.encode(envelope.as_bytes()),
    });
    if let Some(sha) = sha {
        payload["sha"] = serde_json::Value::String(sha);
    }
    let resp = send(
        github_request(
            reqwest::Method::PUT,
            &contents_url(&settings.owner, &settings.repo, upload_path),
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

    let (_, body) = fetch_remote_file(&settings).await?.ok_or_else(|| {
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

    let password_owned = Zeroizing::new(password.to_string());
    let plaintext = Zeroizing::new(
        tauri::async_runtime::spawn_blocking(move || {
            sync_crypto::decrypt_config(&envelope, &password_owned)
        })
        .await
        .map_err(|e| AppError::internal(format!("解密任务异常：{e}")))?
        .map_err(map_crypto_error)?,
    );

    let downloaded: AppConfig = serde_json::from_slice(&plaintext).map_err(|_| {
        AppError::config("解密后的内容不是有效的 Yida 配置，已取消下载以免覆盖本机配置")
    })?;
    drop(plaintext);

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
    match &result {
        Ok(cfg) => {
            let _ = app.emit("config:updated", cfg.clone());
        }
        Err(err) => logging::log_app_error("sync.upload_failed", err, &[]),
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
        github_login: cfg.sync_github_login.clone(),
        github_avatar: cfg.sync_github_avatar.clone(),
        auth_method: cfg.sync_auth_method.clone(),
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

// ---------------------------------------------------------------------------
// GitHub Device Flow sign-in (OAuth App, public client id, no secret).
// The user authorizes in the browser with a short code; we poll for an
// access token, then auto-derive `{login}/yida-config` (creating
// the private repo if needed) and reuse the encrypted sync above.
// Scope is `repo` (GitHub OAuth cannot scope to one repository like a
// fine-grained PAT can); the token is DPAPI-stored and never logged.
// ---------------------------------------------------------------------------

const OAUTH_CLIENT_ID: &str = "Ov23lijLUVnEzMGtBTw0";
const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
const ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const DEVICE_VERIFICATION_URI: &str = "https://github.com/login/device";
const SYNC_REPO_NAME: &str = "yida-config";

struct PendingLogin {
    device_code: String,
    expires_at_ms: i64,
    interval_secs: u64,
}

static PENDING_LOGIN: std::sync::Mutex<Option<PendingLogin>> = std::sync::Mutex::new(None);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLoginStart {
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLoginPoll {
    /// "pending" | "slow_down" | "authorized"
    pub status: String,
    pub interval: Option<u64>,
    pub login: Option<String>,
    pub avatar_url: Option<String>,
    pub repo: Option<String>,
    pub config: Option<AppConfig>,
}

fn parse_device_code_response(body: &serde_json::Value) -> AppResult<(String, DeviceLoginStart)> {
    let get_str = |key: &str| {
        body.get(key)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    let device_code = get_str("device_code")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::auth("GitHub 登录初始化失败，请稍后重试"))?;
    let user_code = get_str("user_code")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::auth("GitHub 登录初始化失败，请稍后重试"))?;
    // Only ever open GitHub's own device page, whatever the payload says.
    let verification_uri = get_str("verification_uri")
        .filter(|u| u.starts_with("https://github.com/login/device"))
        .unwrap_or_else(|| DEVICE_VERIFICATION_URI.to_string());
    Ok((
        device_code,
        DeviceLoginStart {
            user_code,
            verification_uri,
            expires_in: body
                .get("expires_in")
                .and_then(|v| v.as_u64())
                .unwrap_or(900),
            interval: body
                .get("interval")
                .and_then(|v| v.as_u64())
                .unwrap_or(5)
                .max(1),
        },
    ))
}

#[derive(Debug, PartialEq)]
enum TokenPoll {
    Pending,
    SlowDown,
    Authorized(String),
}

fn parse_token_response(body: &serde_json::Value) -> AppResult<TokenPoll> {
    if let Some(token) = body.get("access_token").and_then(|v| v.as_str()) {
        if !token.is_empty() {
            return Ok(TokenPoll::Authorized(token.to_string()));
        }
    }
    match body.get("error").and_then(|v| v.as_str()).unwrap_or("") {
        "authorization_pending" => Ok(TokenPoll::Pending),
        "slow_down" => Ok(TokenPoll::SlowDown),
        "expired_token" => Err(AppError::auth(
            "登录验证码已过期，请重新点「用 GitHub 登录」",
        )),
        "access_denied" => Err(AppError::auth("已取消 GitHub 授权，未登录")),
        "incorrect_client_credentials" | "unauthorized_client" => Err(AppError::auth(
            "GitHub 登录应用配置异常，请改用手动 Token 或联系开发者",
        )),
        _ => Err(AppError::auth("GitHub 登录失败，请重新尝试")),
    }
}

/// `{login}/yida-config`, validating the login charset so the
/// slug is safe to embed in API URLs (same rule as `parse_sync_repo`).
fn derive_sync_repo(login: &str) -> AppResult<String> {
    derive_sync_repo_named(login, SYNC_REPO_NAME)
}

fn derive_sync_repo_named(login: &str, repo_name: &str) -> AppResult<String> {
    let valid = !login.is_empty()
        && login.len() <= 39
        && !login.starts_with('-')
        && !login.ends_with('-')
        && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !valid {
        return Err(AppError::auth("GitHub 返回的用户名异常，已取消登录"));
    }
    Ok(format!("{login}/{repo_name}"))
}

fn parse_github_user(body: &serde_json::Value) -> AppResult<(String, String)> {
    let login = body
        .get("login")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::auth("无法读取 GitHub 账号信息，请重新登录"))?
        .to_string();
    let avatar = body
        .get("avatar_url")
        .and_then(|v| v.as_str())
        .filter(|u| u.starts_with("https://"))
        .unwrap_or("")
        .to_string();
    Ok((login, avatar))
}

/// `Some(true/false)` when the repo payload states visibility.
fn repo_is_private(body: &serde_json::Value) -> Option<bool> {
    body.get("private").and_then(|v| v.as_bool())
}

fn form_body(pairs: &[(&str, &str)]) -> String {
    // Values here are the public client id, fixed scope/grant strings
    // and GitHub-issued device codes (URL-safe charset); still encode
    // the few characters that could break the form format.
    pairs
        .iter()
        .map(|(k, v)| {
            let encoded: String = v
                .chars()
                .map(|c| match c {
                    'A'..='Z' | 'a'..='z' | '0'..='9' | '-' | '_' | '.' | '~' => c.to_string(),
                    c => c.to_string().bytes().map(|b| format!("%{b:02X}")).collect(),
                })
                .collect();
            format!("{k}={encoded}")
        })
        .collect::<Vec<_>>()
        .join("&")
}

async fn post_oauth_form(url: &str, pairs: &[(&str, &str)]) -> AppResult<serde_json::Value> {
    let resp = send(
        shared_http_client()
            .post(url)
            .timeout(REQUEST_TIMEOUT)
            .header(reqwest::header::ACCEPT, "application/json")
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(form_body(pairs)),
    )
    .await?;
    let status = resp.status();
    if !status.is_success() && status != reqwest::StatusCode::BAD_REQUEST {
        return Err(github_status_error(status, is_rate_limited(&resp)));
    }
    resp.json()
        .await
        .map_err(|_| AppError::network("GitHub 返回的数据无法解析，请稍后重试"))
}

fn open_in_browser(url: &str) {
    // Fixed GitHub URL only (validated by callers); best effort.
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

#[tauri::command]
pub fn open_github_device_page() {
    open_in_browser(DEVICE_VERIFICATION_URI);
}

#[tauri::command]
pub async fn github_login_start() -> AppResult<DeviceLoginStart> {
    let body = post_oauth_form(
        DEVICE_CODE_URL,
        &[("client_id", OAUTH_CLIENT_ID), ("scope", "repo")],
    )
    .await?;
    let (device_code, start) = parse_device_code_response(&body)?;
    {
        let mut pending = PENDING_LOGIN
            .lock()
            .map_err(|e| AppError::internal(format!("登录状态锁失败：{e}")))?;
        *pending = Some(PendingLogin {
            device_code,
            expires_at_ms: now_epoch_ms() + (start.expires_in as i64) * 1000,
            interval_secs: start.interval,
        });
    }
    open_in_browser(&start.verification_uri);
    logging::info("sync.github_login_started", &[]);
    Ok(start)
}

#[tauri::command]
pub fn github_login_cancel() {
    if let Ok(mut pending) = PENDING_LOGIN.lock() {
        *pending = None;
    }
}

/// `Ok(None)` = repo does not exist (404); `Ok(Some(true))` =
/// private; `Ok(Some(false))` = exists but not private.
async fn repo_visibility(token: &str, repo_slug: &str) -> AppResult<Option<bool>> {
    let repo_url = format!("{GITHUB_API_BASE}/repos/{repo_slug}");
    let resp = send(github_request(reqwest::Method::GET, &repo_url, token)).await?;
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
    Ok(Some(repo_is_private(&body) == Some(true)))
}

fn public_repo_error(repo_slug: &str) -> AppError {
    AppError::config(format!(
        "仓库 {repo_slug} 不是私有仓库，已取消同步以免泄漏加密配置；请将其改为 Private 或改名后重试"
    ))
}

/// Ensures the sync repo exists and is private, creating
/// `{login}/yida-config` (auto-init) when missing. A pre-rename
/// `{login}/snaptrans-config` private repo is reused as-is so the
/// already-synced config is not orphaned. Refuses public repos.
async fn ensure_sync_repo(token: &str, login: &str) -> AppResult<String> {
    let repo_slug = derive_sync_repo(login)?;
    match repo_visibility(token, &repo_slug).await? {
        Some(true) => return Ok(repo_slug),
        Some(false) => return Err(public_repo_error(&repo_slug)),
        None => {}
    }
    // Rename compat: keep using the legacy repo when it exists.
    let legacy_slug = derive_sync_repo_named(login, LEGACY_SYNC_REPO_NAME)?;
    if repo_visibility(token, &legacy_slug).await? == Some(true) {
        logging::info("sync.repo_legacy_reused", &[("repo", &legacy_slug)]);
        return Ok(legacy_slug);
    }
    let resp = send(
        github_request(
            reqwest::Method::POST,
            &format!("{GITHUB_API_BASE}/user/repos"),
            token,
        )
        .json(&serde_json::json!({
            "name": SYNC_REPO_NAME,
            "private": true,
            "auto_init": true,
            "description": "Yida encrypted config sync (private)",
        })),
    )
    .await?;
    let status = resp.status();
    if status.is_success() {
        logging::info("sync.repo_created", &[("repo", &repo_slug)]);
        return Ok(repo_slug);
    }
    if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY {
        // Created concurrently (or name taken): re-check visibility.
        if repo_visibility(token, &repo_slug).await? == Some(true) {
            return Ok(repo_slug);
        }
        return Err(AppError::config(format!(
            "无法创建私有仓库 {repo_slug}（名称可能已被占用），请检查后重试"
        )));
    }
    Err(github_status_error(status, is_rate_limited(&resp)))
}

#[tauri::command]
pub async fn github_login_poll(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<DeviceLoginPoll> {
    let (device_code, interval_secs) = {
        let pending = PENDING_LOGIN
            .lock()
            .map_err(|e| AppError::internal(format!("登录状态锁失败：{e}")))?;
        match pending.as_ref() {
            Some(p) if now_epoch_ms() < p.expires_at_ms => (p.device_code.clone(), p.interval_secs),
            Some(_) => {
                drop(pending);
                github_login_cancel();
                return Err(AppError::auth(
                    "登录验证码已过期，请重新点「用 GitHub 登录」",
                ));
            }
            None => {
                return Err(AppError::auth(
                    "没有进行中的 GitHub 登录，请重新点「用 GitHub 登录」",
                ))
            }
        }
    };
    let body = post_oauth_form(
        ACCESS_TOKEN_URL,
        &[
            ("client_id", OAUTH_CLIENT_ID),
            ("device_code", &device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ],
    )
    .await?;
    let token = match parse_token_response(&body) {
        Ok(TokenPoll::Pending) => {
            return Ok(DeviceLoginPoll {
                status: "pending".into(),
                interval: Some(interval_secs),
                login: None,
                avatar_url: None,
                repo: None,
                config: None,
            })
        }
        Ok(TokenPoll::SlowDown) => {
            let new_interval = interval_secs + 5;
            if let Ok(mut pending) = PENDING_LOGIN.lock() {
                if let Some(p) = pending.as_mut() {
                    p.interval_secs = new_interval;
                }
            }
            return Ok(DeviceLoginPoll {
                status: "slow_down".into(),
                interval: Some(new_interval),
                login: None,
                avatar_url: None,
                repo: None,
                config: None,
            });
        }
        Ok(TokenPoll::Authorized(token)) => token,
        Err(err) => {
            github_login_cancel();
            return Err(err);
        }
    };
    github_login_cancel();

    let resp = send(github_request(
        reqwest::Method::GET,
        &format!("{GITHUB_API_BASE}/user"),
        &token,
    ))
    .await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(github_status_error(status, is_rate_limited(&resp)));
    }
    let user_body: serde_json::Value = resp
        .json()
        .await
        .map_err(|_| AppError::network("GitHub 返回的数据无法解析，请稍后重试"))?;
    let (login, avatar) = parse_github_user(&user_body)?;
    let repo_slug = ensure_sync_repo(&token, &login).await?;

    let mut current = snapshot_config(&state)?;
    if current.sync_repo != repo_slug {
        current.sync_last_at = None;
    }
    current.sync_token = token;
    current.has_sync_token = true;
    current.sync_repo = repo_slug.clone();
    current.sync_github_login = login.clone();
    current.sync_github_avatar = avatar.clone();
    current.sync_auth_method = "oauth".into();
    apply_config(&app, &state, current.clone()).map_err(AppError::internal)?;
    logging::info("sync.github_login_ok", &[("repo", &repo_slug)]);
    let cfg = config::sanitize_for_frontend(&current);
    let _ = app.emit("config:updated", cfg.clone());
    Ok(DeviceLoginPoll {
        status: "authorized".into(),
        interval: None,
        login: Some(login),
        avatar_url: Some(avatar),
        repo: Some(repo_slug),
        config: Some(cfg),
    })
}

#[tauri::command]
pub fn github_logout(app: AppHandle, state: State<'_, AppState>) -> AppResult<AppConfig> {
    github_login_cancel();
    let mut current = snapshot_config(&state)?;
    current.sync_token.clear();
    current.has_sync_token = false;
    current.sync_github_login.clear();
    current.sync_github_avatar.clear();
    current.sync_auth_method.clear();
    apply_config(&app, &state, current.clone()).map_err(AppError::internal)?;
    logging::info("sync.github_logout", &[]);
    let cfg = config::sanitize_for_frontend(&current);
    let _ = app.emit("config:updated", cfg.clone());
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_repo_accepts_slug_and_pasted_urls() {
        assert_eq!(
            parse_sync_repo("seerking/yida-config").unwrap(),
            ("seerking".into(), "yida-config".into())
        );
        assert_eq!(
            parse_sync_repo("  https://github.com/seerking/yida-config.git ").unwrap(),
            ("seerking".into(), "yida-config".into())
        );
        assert_eq!(
            parse_sync_repo("github.com/seerking/yida-config/").unwrap(),
            ("seerking".into(), "yida-config".into())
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
        cfg.sync_repo = "seerking/yida-config".into();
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
        local.sync_repo = "seerking/yida-config".into();
        local.sync_token = "local-token".into();
        local.sync_auto_pull = false;
        local.sync_remember_password = true;
        local.sync_password = "local-password".into();

        let merged = prepare_downloaded_config(downloaded, &local, 999).unwrap();
        assert_eq!(merged.providers[1].api_key, "sk-from-remote");
        assert!(merged.providers[1].has_api_key);
        assert_eq!(merged.sync_repo, "seerking/yida-config");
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
    #[test]
    fn device_code_response_parsing() {
        let body = serde_json::json!({
            "device_code": "dc123", "user_code": "WDJB-MJHT",
            "verification_uri": "https://github.com/login/device",
            "expires_in": 900, "interval": 5
        });
        let (code, start) = parse_device_code_response(&body).unwrap();
        assert_eq!(code, "dc123");
        assert_eq!(start.user_code, "WDJB-MJHT");
        assert_eq!(start.interval, 5);
        // Hostile verification_uri falls back to GitHub's own page.
        let evil = serde_json::json!({
            "device_code": "x", "user_code": "AAAA-BBBB",
            "verification_uri": "https://evil.example/phish"
        });
        let (_, start) = parse_device_code_response(&evil).unwrap();
        assert_eq!(start.verification_uri, DEVICE_VERIFICATION_URI);
        assert!(parse_device_code_response(&serde_json::json!({})).is_err());
    }

    #[test]
    fn token_poll_state_machine() {
        assert_eq!(
            parse_token_response(&serde_json::json!({"error": "authorization_pending"})).unwrap(),
            TokenPoll::Pending
        );
        assert_eq!(
            parse_token_response(&serde_json::json!({"error": "slow_down"})).unwrap(),
            TokenPoll::SlowDown
        );
        assert_eq!(
            parse_token_response(&serde_json::json!({"access_token": "gho_x"})).unwrap(),
            TokenPoll::Authorized("gho_x".into())
        );
        for err in [
            "expired_token",
            "access_denied",
            "incorrect_client_credentials",
        ] {
            let e = parse_token_response(&serde_json::json!({"error": err})).unwrap_err();
            assert_eq!(e.code(), "auth", "{err}");
        }
    }

    #[test]
    fn derive_repo_and_user_parsing() {
        assert_eq!(
            derive_sync_repo("seerking").unwrap(),
            "seerking/yida-config"
        );
        for bad in ["", "-x", "x-", "a/b", "a b", "a.b"] {
            assert!(derive_sync_repo(bad).is_err(), "{bad:?}");
        }
        let (login, avatar) = parse_github_user(&serde_json::json!({
            "login": "seerking", "avatar_url": "https://avatars.githubusercontent.com/u/1"
        }))
        .unwrap();
        assert_eq!(login, "seerking");
        assert!(avatar.starts_with("https://"));
        assert!(parse_github_user(&serde_json::json!({})).is_err());
        assert_eq!(
            repo_is_private(&serde_json::json!({"private": true})),
            Some(true)
        );
        assert_eq!(
            repo_is_private(&serde_json::json!({"private": false})),
            Some(false)
        );
        assert_eq!(repo_is_private(&serde_json::json!({})), None);
    }

    #[test]
    fn form_body_encodes_reserved_chars() {
        assert_eq!(
            form_body(&[("client_id", "Ov23"), ("scope", "repo")]),
            "client_id=Ov23&scope=repo"
        );
        assert_eq!(
            form_body(&[("grant_type", "urn:ietf:params:oauth:grant-type:device_code")]),
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"
        );
    }
}
