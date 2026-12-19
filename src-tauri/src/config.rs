use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

use crate::logging;
use crate::security;

fn default_true() -> bool {
    true
}

static CONFIG_WRITE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
/// Preserves raw `dpapi:...` ciphertexts that failed to decrypt so saving unrelated settings
/// never permanently wipes the user's stored credentials on disk.
static UNDECRYPTABLE_KEYS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    OpenaiCompatible,
    Deepl,
    LocalHunyuan,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelectionMode {
    /// Show a non-activating mini toolbar (translate / copy + enabled actions) near the selection (default)
    Toolbar,
    /// Show a lightweight non-activating icon near cursor; click to translate
    Badge,
    /// Show a non-activating 6-sector circular quick-action wheel around cursor
    Radial,
    /// Immediately copy & open translator window on drag/double-click
    Auto,
    /// Disable mouse hook; only translate via global shortcut
    ShortcutOnly,
}

impl Default for SelectionMode {
    fn default() -> Self {
        Self::Toolbar
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuickAction {
    Translate,
    Copy,
    Explain,
    Polish,
    Summarize,
    Speak,
}

impl QuickAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Translate => "翻译",
            Self::Copy => "复制",
            Self::Explain => "解释",
            Self::Polish => "润色",
            Self::Summarize => "总结",
            Self::Speak => "朗读",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OcrEngineKind {
    /// Offline RapidOCR (PP-OCR ONNX sidecar), falls back to Windows OCR if not installed
    RapidOcr,
    /// Zero-dependency built-in Windows.Media.Ocr
    WindowsOcr,
    /// Remote HTTP OCR service (e.g. RapidOCR FastAPI)
    RemoteOcr,
}

impl Default for OcrEngineKind {
    fn default() -> Self {
        Self::RapidOcr
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScreenshotMode {
    /// PixPin-style: keep selection for resize/move/toolbar confirm (default)
    Adjustable,
    /// Instant OCR: submit immediately upon mouse release
    Instant,
}

impl Default for ScreenshotMode {
    fn default() -> Self {
        Self::Adjustable
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::System
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    #[serde(default)]
    pub has_api_key: bool,
    pub model: String,
    pub system_prompt: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutConfig {
    pub screenshot: String,
    pub selection: String,
    pub toggle_window: String,
}

fn default_ocr_remote_url() -> String {
    "https://ocr.0910.men".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub active_provider_id: String,
    pub source_lang: String,
    pub target_lang: String,
    #[serde(default = "default_true")]
    pub mouse_selection_translate: bool,
    #[serde(default)]
    pub selection_mode: SelectionMode,
    /// Optional quick actions; translate + copy are always shown.
    /// Missing in older configs -> default true (unchanged behaviour).
    #[serde(default = "default_true")]
    pub show_explain: bool,
    #[serde(default = "default_true")]
    pub show_polish: bool,
    #[serde(default = "default_true")]
    pub show_summarize: bool,
    #[serde(default = "default_true")]
    pub show_speak: bool,
    #[serde(default)]
    pub screenshot_mode: ScreenshotMode,
    #[serde(default)]
    pub ocr_engine: OcrEngineKind,
    #[serde(default = "default_ocr_remote_url")]
    pub ocr_remote_url: String,
    #[serde(default)]
    pub ocr_remote_key: String,
    #[serde(default)]
    pub has_ocr_remote_key: bool,
    #[serde(default)]
    pub theme_mode: ThemeMode,
    #[serde(default)]
    pub excluded_apps: Vec<String>,
    #[serde(default)]
    pub auto_unwrap_lines: bool,
    pub clipboard_watch: bool,
    pub auto_hide_on_blur: bool,
    pub launch_at_startup: bool,
    pub shortcuts: ShortcutConfig,
    pub providers: Vec<ProviderConfig>,
    /// GitHub config sync: `owner/repo` of the user's *private* repo
    /// holding the encrypted config envelope. Empty = sync not set up.
    #[serde(default)]
    pub sync_repo: String,
    /// Fine-grained PAT for that repo only. DPAPI-encrypted on disk,
    /// stripped before IPC (see `has_sync_token`), never uploaded.
    #[serde(default)]
    pub sync_token: String,
    #[serde(default)]
    pub has_sync_token: bool,
    /// Pull the remote config once at startup. Only takes effect when
    /// the encryption password is also remembered (see below).
    #[serde(default)]
    pub sync_auto_pull: bool,
    /// Opt-in: remember the sync encryption password (DPAPI on disk)
    /// so startup auto-pull can decrypt. Off by default; the password
    /// is otherwise only held in memory for one manual sync.
    #[serde(default)]
    pub sync_remember_password: bool,
    #[serde(default)]
    pub sync_password: String,
    #[serde(default)]
    pub has_sync_password: bool,
    /// Epoch milliseconds of the last successful upload/download.
    #[serde(default)]
    pub sync_last_at: Option<i64>,
    /// GitHub login from Device Flow sign-in (empty for manual PAT).
    /// Local identity only: never uploaded, preserved on download.
    #[serde(default)]
    pub sync_github_login: String,
    #[serde(default)]
    pub sync_github_avatar: String,
    /// "oauth" | "pat" | "" — how `sync_token` was obtained.
    #[serde(default)]
    pub sync_auth_method: String,
}

impl AppConfig {
    /// Quick actions shown on the mini toolbar / radial wheel, in display
    /// order. Translate + copy are always present (2..=6 entries).
    pub fn enabled_quick_actions(&self) -> Vec<QuickAction> {
        let mut actions = vec![QuickAction::Translate, QuickAction::Copy];
        if self.show_explain {
            actions.push(QuickAction::Explain);
        }
        if self.show_polish {
            actions.push(QuickAction::Polish);
        }
        if self.show_summarize {
            actions.push(QuickAction::Summarize);
        }
        if self.show_speak {
            actions.push(QuickAction::Speak);
        }
        actions
    }
}

pub fn default_hunyuan_provider() -> ProviderConfig {
    ProviderConfig {
        id: "hunyuan-local".into(),
        name: "混元离线 HY-MT1.5-1.8B".into(),
        kind: ProviderKind::LocalHunyuan,
        enabled: true,
        base_url: "local://hunyuan".into(),
        api_key: String::new(),
        has_api_key: false,
        model: "HY-MT1.5-1.8B-Q4_K_M".into(),
        system_prompt: None,
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            active_provider_id: "hunyuan-local".into(),
            source_lang: "auto".into(),
            target_lang: "zh-CN".into(),
            mouse_selection_translate: true,
            selection_mode: SelectionMode::Toolbar,
            show_explain: true,
            show_polish: true,
            show_summarize: true,
            show_speak: true,
            screenshot_mode: ScreenshotMode::Adjustable,
            ocr_engine: OcrEngineKind::RapidOcr,
            ocr_remote_url: default_ocr_remote_url(),
            ocr_remote_key: String::new(),
            has_ocr_remote_key: false,
            theme_mode: ThemeMode::System,
            excluded_apps: Vec::new(),
            auto_unwrap_lines: false,
            clipboard_watch: false,
            auto_hide_on_blur: true,
            launch_at_startup: false,
            sync_repo: String::new(),
            sync_token: String::new(),
            has_sync_token: false,
            sync_auto_pull: false,
            sync_remember_password: false,
            sync_password: String::new(),
            has_sync_password: false,
            sync_last_at: None,
            sync_github_login: String::new(),
            sync_github_avatar: String::new(),
            sync_auth_method: String::new(),
            shortcuts: ShortcutConfig {
                screenshot: "Alt+Q".into(),
                selection: "Alt+D".into(),
                toggle_window: "Alt+Space".into(),
            },
            providers: vec![
                default_hunyuan_provider(),
                ProviderConfig {
                    id: "openai-default".into(),
                    name: "OpenAI / 兼容大模型".into(),
                    kind: ProviderKind::OpenaiCompatible,
                    enabled: true,
                    base_url: "https://api.openai.com/v1".into(),
                    api_key: String::new(),
                    has_api_key: false,
                    model: "gpt-4o-mini".into(),
                    system_prompt: Some(
                        "You are Yida, a precise and natural translator. Translate the user's text directly into the target language without extra explanation.".into(),
                    ),
                },
                ProviderConfig {
                    id: "ollama-local".into(),
                    name: "Ollama 本地模型".into(),
                    kind: ProviderKind::OpenaiCompatible,
                    enabled: true,
                    base_url: "http://127.0.0.1:11434/v1".into(),
                    api_key: "ollama".into(),
                    has_api_key: true,
                    model: "qwen2.5:7b".into(),
                    system_prompt: Some(
                        "Translate the user's text accurately and naturally into the target language. Output only the translation.".into(),
                    ),
                },
                ProviderConfig {
                    id: "deepl-default".into(),
                    name: "DeepL API".into(),
                    kind: ProviderKind::Deepl,
                    enabled: true,
                    base_url: "https://api-free.deepl.com/v2/translate".into(),
                    api_key: String::new(),
                    has_api_key: false,
                    model: "default".into(),
                    system_prompt: None,
                },
            ],
        }
    }
}

/// Returns a copy of `cfg` safe to send over IPC to the WebView: plaintext API keys are stripped
/// and replaced with `has_api_key` / `has_ocr_remote_key` booleans.
pub fn sanitize_for_frontend(cfg: &AppConfig) -> AppConfig {
    let mut out = cfg.clone();
    out.has_ocr_remote_key = !out.ocr_remote_key.trim().is_empty();
    out.ocr_remote_key.clear();
    out.has_sync_token = !out.sync_token.trim().is_empty();
    out.sync_token.clear();
    out.has_sync_password = !out.sync_password.trim().is_empty();
    out.sync_password.clear();
    for p in &mut out.providers {
        p.has_api_key = !p.api_key.trim().is_empty();
        p.api_key.clear();
    }
    out
}

/// Human-readable, secret-free configuration summary for the
/// diagnostics export. Provider name/model and endpoint **host** are
/// included (they are what support needs to reproduce a setup); API
/// keys appear only as `has_api_key` booleans, system prompts and
/// excluded-app names are omitted entirely.
pub fn diagnostics_summary(cfg: &AppConfig) -> String {
    let mut out = String::new();
    out.push_str(&format!("active_provider_id: {}\n", cfg.active_provider_id));
    out.push_str(&format!(
        "source_lang: {}  target_lang: {}\n",
        cfg.source_lang, cfg.target_lang
    ));
    out.push_str(&format!(
        "selection_mode: {:?}  screenshot_mode: {:?}  theme_mode: {:?}\n",
        cfg.selection_mode, cfg.screenshot_mode, cfg.theme_mode
    ));
    out.push_str(&format!(
        "mouse_selection_translate: {}  clipboard_watch: {}  auto_hide_on_blur: {}  launch_at_startup: {}  auto_unwrap_lines: {}  show_explain: {}  show_polish: {}  show_summarize: {}  show_speak: {}\n",
        cfg.mouse_selection_translate,
        cfg.clipboard_watch,
        cfg.auto_hide_on_blur,
        cfg.launch_at_startup,
        cfg.auto_unwrap_lines,
        cfg.show_explain,
        cfg.show_polish,
        cfg.show_summarize,
        cfg.show_speak
    ));
    out.push_str(&format!(
        "shortcuts: screenshot={} selection={} toggle_window={}\n",
        cfg.shortcuts.screenshot, cfg.shortcuts.selection, cfg.shortcuts.toggle_window
    ));
    out.push_str(&format!(
        "excluded_apps_count: {}\n",
        cfg.excluded_apps.len()
    ));
    out.push_str(&format!(
        "ocr_engine: {:?}  ocr_remote_host: {}  has_ocr_remote_key: {}\n",
        cfg.ocr_engine,
        logging::endpoint_host(&cfg.ocr_remote_url),
        !cfg.ocr_remote_key.trim().is_empty()
    ));
    out.push_str(&format!(
        "sync_repo: {}  has_sync_token: {}  sync_auto_pull: {}  sync_remember_password: {}  has_sync_password: {}  sync_last_at: {}\n",
        if cfg.sync_repo.trim().is_empty() {
            "(未配置)".to_string()
        } else {
            logging::scrub_value(cfg.sync_repo.trim())
        },
        !cfg.sync_token.trim().is_empty(),
        cfg.sync_auto_pull,
        cfg.sync_remember_password,
        !cfg.sync_password.trim().is_empty(),
        cfg.sync_last_at
            .map(|ms| ms.to_string())
            .unwrap_or_else(|| "never".into())
    ));
    out.push_str("providers:\n");
    for p in &cfg.providers {
        out.push_str(&format!(
            "  - name: {}  kind: {:?}  enabled: {}  model: {}  endpoint_host: {}  has_api_key: {}\n",
            logging::scrub_value(&p.name),
            p.kind,
            p.enabled,
            logging::scrub_value(&p.model),
            logging::endpoint_host(&p.base_url),
            !p.api_key.trim().is_empty()
        ));
    }
    out
}

/// Merges stored plaintext secrets into an incoming frontend `AppConfig` when the frontend left
/// `api_key` / `ocr_remote_key` empty while keeping `has_api_key` / `has_ocr_remote_key` true.
pub fn merge_secrets_from_stored(incoming: &mut AppConfig, stored: &AppConfig) {
    if incoming.ocr_remote_key.trim().is_empty() && incoming.has_ocr_remote_key {
        incoming.ocr_remote_key = stored.ocr_remote_key.clone();
    }
    incoming.has_ocr_remote_key = !incoming.ocr_remote_key.trim().is_empty();

    if incoming.sync_token.trim().is_empty() && incoming.has_sync_token {
        incoming.sync_token = stored.sync_token.clone();
    }
    incoming.has_sync_token = !incoming.sync_token.trim().is_empty();

    if !incoming.sync_remember_password {
        // Turning "remember password" off must forget the saved
        // password immediately, even if the frontend still reports
        // has_sync_password=true from before the toggle.
        incoming.sync_password.clear();
    } else if incoming.sync_password.trim().is_empty() && incoming.has_sync_password {
        incoming.sync_password = stored.sync_password.clone();
    }
    incoming.has_sync_password = !incoming.sync_password.trim().is_empty();

    for p in &mut incoming.providers {
        if p.api_key.trim().is_empty() && p.has_api_key {
            if let Some(prev) = stored.providers.iter().find(|s| s.id == p.id) {
                p.api_key = prev.api_key.clone();
            }
        }
        p.has_api_key = !p.api_key.trim().is_empty();
    }
}

/// Decrypts one DPAPI-protected field in place. On failure the raw
/// ciphertext is stashed in `map` under `key` (and the field cleared)
/// so a later save restores it verbatim instead of wiping the stored
/// credential — e.g. after the config file was copied from another PC.
fn decrypt_preserving(map: &mut HashMap<String, String>, key: &str, field: &mut String) {
    if field.is_empty() {
        return;
    }
    match security::decrypt_secret(field) {
        Ok(plain) => *field = plain,
        Err(_) => {
            map.insert(key.to_string(), field.clone());
            field.clear();
        }
    }
}

/// Encrypts one secret field in place for disk. An empty field is
/// refilled from the preserved-ciphertext `map` when available; a
/// non-empty field is DPAPI-encrypted and drops any preserved entry.
fn encrypt_preserving(
    map: &mut Option<&mut HashMap<String, String>>,
    key: &str,
    field: &mut String,
) -> Result<(), String> {
    if field.is_empty() {
        if let Some(map) = map.as_deref() {
            if let Some(preserved) = map.get(key) {
                *field = preserved.clone();
            }
        }
    } else {
        *field = security::encrypt_secret(field)?;
        if let Some(map) = map.as_deref_mut() {
            map.remove(key);
        }
    }
    Ok(())
}

/// Pre-rename bundle identifier; its app-data directory holds the
/// existing config (DPAPI ciphertexts included — same machine and
/// user, so they still decrypt), downloaded models and logs.
const LEGACY_IDENTIFIER: &str = "com.seerking.snaptrans";

/// One-time rename migration: when the new identifier's directory
/// has no config yet but the legacy SnapTrans directory does, move
/// everything across (per-entry rename, same volume; entries that
/// already exist in the new directory are left untouched). Runs
/// before config load so an upgraded install keeps its settings,
/// API keys and offline models instead of starting fresh.
/// Best-effort: failures only mean the old data stays in place.
pub fn migrate_legacy_app_data(app: &AppHandle) {
    let mut seen: Vec<PathBuf> = Vec::new();
    for dir in [
        app.path().app_data_dir().ok(),
        app.path().app_config_dir().ok(),
    ]
    .into_iter()
    .flatten()
    {
        if seen.contains(&dir) {
            continue;
        }
        seen.push(dir.clone());
        let moved = migrate_legacy_dir(&dir);
        if moved > 0 {
            logging::info(
                "app.legacy_data_migrated",
                &[("entries", &moved.to_string())],
            );
        }
    }
}

fn migrate_legacy_dir(new_dir: &Path) -> usize {
    if new_dir.join("config.json").exists() {
        return 0;
    }
    let Some(parent) = new_dir.parent() else {
        return 0;
    };
    let legacy_dir = parent.join(LEGACY_IDENTIFIER);
    if legacy_dir == new_dir || !legacy_dir.join("config.json").exists() {
        return 0;
    }
    move_missing_entries(&legacy_dir, new_dir)
}

/// Moves every entry of `src` that does not yet exist in `dst`
/// (recursing into directories present on both sides). Returns the
/// number of top-level entries moved or merged.
fn move_missing_entries(src: &Path, dst: &Path) -> usize {
    if fs::create_dir_all(dst).is_err() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return 0;
    };
    let mut moved = 0;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if to.exists() {
            if is_dir && to.is_dir() {
                move_missing_entries(&from, &to);
                moved += 1;
            }
            continue;
        }
        // Same-volume rename is instant even for the ~1 GB model;
        // fall back to copy if the rename is refused (locked file).
        let ok = fs::rename(&from, &to).is_ok()
            || if is_dir {
                copy_dir_recursive(&from, &to)
            } else {
                fs::copy(&from, &to).is_ok()
            };
        if ok {
            moved += 1;
        }
    }
    moved
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> bool {
    if fs::create_dir_all(dst).is_err() {
        return false;
    }
    let Ok(entries) = fs::read_dir(src) else {
        return false;
    };
    let mut all_ok = true;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let ok = if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            copy_dir_recursive(&from, &to)
        } else {
            fs::copy(&from, &to).is_ok()
        };
        all_ok &= ok;
    }
    all_ok
}

fn config_file_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_config_dir()
        .map_err(|e| format!("Failed to resolve app config dir: {e}"))?;
    fs::create_dir_all(&dir).map_err(|e| format!("Failed to create config dir: {e}"))?;
    Ok(dir.join("config.json"))
}

pub fn load_config(app: &AppHandle) -> AppConfig {
    let Ok(path) = config_file_path(app) else {
        return AppConfig::default();
    };
    if !path.exists() {
        return AppConfig::default();
    }
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => return AppConfig::default(),
    };
    let mut cfg = match serde_json::from_str::<AppConfig>(&raw) {
        Ok(parsed) => parsed,
        Err(_) => {
            let backup = path.with_extension("json.corrupt");
            let _ = fs::copy(&path, backup);
            AppConfig::default()
        }
    };

    // Decrypt DPAPI-protected secrets in memory; preserve raw ciphertext if decryption fails
    let undecryptable = UNDECRYPTABLE_KEYS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut map) = undecryptable.lock() {
        map.clear();
        for p in &mut cfg.providers {
            let id = p.id.clone();
            decrypt_preserving(&mut map, &id, &mut p.api_key);
        }
        decrypt_preserving(&mut map, "__ocr_remote_key__", &mut cfg.ocr_remote_key);
        decrypt_preserving(&mut map, "__sync_token__", &mut cfg.sync_token);
        decrypt_preserving(&mut map, "__sync_password__", &mut cfg.sync_password);
    }

    if !cfg
        .providers
        .iter()
        .any(|p| p.kind == ProviderKind::LocalHunyuan)
    {
        cfg.providers.insert(0, default_hunyuan_provider());
    }

    cfg.has_ocr_remote_key = !cfg.ocr_remote_key.trim().is_empty();
    cfg.has_sync_token = !cfg.sync_token.trim().is_empty();
    cfg.has_sync_password = !cfg.sync_password.trim().is_empty();
    for p in &mut cfg.providers {
        p.has_api_key = !p.api_key.trim().is_empty();
    }

    cfg
}

pub fn save_config(app: &AppHandle, config: &AppConfig) -> Result<(), String> {
    let _write_guard = CONFIG_WRITE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|e| format!("配置写锁异常: {e}"))?;

    let path = config_file_path(app)?;

    // Encrypt secrets via Windows DPAPI before writing to disk; fail fast instead of writing plaintext
    let mut persisted = config.clone();
    let undecryptable = UNDECRYPTABLE_KEYS.get_or_init(|| Mutex::new(HashMap::new()));
    // A poisoned lock only loses the undecryptable-ciphertext
    // preservation map; encryption itself must still happen.
    let mut map_guard = undecryptable.lock().ok();
    let mut map = map_guard.as_deref_mut();
    for p in &mut persisted.providers {
        let id = p.id.clone();
        encrypt_preserving(&mut map, &id, &mut p.api_key)?;
    }
    encrypt_preserving(
        &mut map,
        "__ocr_remote_key__",
        &mut persisted.ocr_remote_key,
    )?;
    encrypt_preserving(&mut map, "__sync_token__", &mut persisted.sync_token)?;
    encrypt_preserving(&mut map, "__sync_password__", &mut persisted.sync_password)?;

    let raw = serde_json::to_string_pretty(&persisted)
        .map_err(|e| format!("Failed to serialize config: {e}"))?;

    let pid = std::process::id();
    let tmp_path = path.with_extension(format!("json.{pid}.tmp"));
    {
        let mut file =
            File::create(&tmp_path).map_err(|e| format!("Failed to create temp config: {e}"))?;
        file.write_all(raw.as_bytes())
            .map_err(|e| format!("Failed to write temp config: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("Failed to flush temp config: {e}"))?;
    }
    fs::rename(&tmp_path, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("Failed to commit config: {e}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with_secrets() -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.ocr_remote_key = "ocr-secret".into();
        cfg.providers[1].api_key = "sk-test-123".into();
        cfg.sync_repo = "someone/yida-config".into();
        cfg.sync_token = "github_pat_secret-token".into();
        cfg.sync_remember_password = true;
        cfg.sync_password = "sync-encryption-password".into();
        cfg
    }

    #[test]
    fn sanitize_strips_keys_and_sets_flags() {
        let out = sanitize_for_frontend(&cfg_with_secrets());
        assert!(out.ocr_remote_key.is_empty());
        assert!(out.has_ocr_remote_key);
        assert!(out.providers[1].api_key.is_empty());
        assert!(out.providers[1].has_api_key);
        // Sync PAT + remembered password are stripped the same way.
        assert!(out.sync_token.is_empty());
        assert!(out.has_sync_token);
        assert!(out.sync_password.is_empty());
        assert!(out.has_sync_password);
        assert_eq!(out.sync_repo, "someone/yida-config");
        // Providers without a key report has_api_key = false.
        assert!(!out.providers[0].has_api_key);
    }

    #[test]
    fn sanitize_whitespace_key_counts_as_missing() {
        let mut cfg = AppConfig::default();
        cfg.providers[1].api_key = "   ".into();
        let out = sanitize_for_frontend(&cfg);
        assert!(!out.providers[1].has_api_key);
    }

    #[test]
    fn diagnostics_summary_never_contains_secrets() {
        let mut cfg = cfg_with_secrets();
        cfg.providers[1].base_url = "https://user:pass@api.example.com/v1?key=secret".into();
        cfg.providers[1].system_prompt = Some("my private prompt".into());
        cfg.excluded_apps = vec!["some-private-app.exe".into()];
        let summary = diagnostics_summary(&cfg);
        // Useful setup facts are present…
        assert!(
            summary.contains("endpoint_host: api.example.com"),
            "{summary}"
        );
        assert!(summary.contains("has_api_key: true"), "{summary}");
        assert!(summary.contains("has_ocr_remote_key: true"), "{summary}");
        assert!(summary.contains("has_sync_token: true"), "{summary}");
        assert!(summary.contains("has_sync_password: true"), "{summary}");
        assert!(
            summary.contains("sync_repo: someone/yida-config"),
            "{summary}"
        );
        assert!(summary.contains("model: gpt-4o-mini"), "{summary}");
        // …secrets and private content are not.
        for leaked in [
            "sk-test-123",
            "ocr-secret",
            "github_pat_secret-token",
            "sync-encryption-password",
            "user:pass",
            "key=secret",
            "my private prompt",
            "some-private-app.exe",
        ] {
            assert!(!summary.contains(leaked), "leaked {leaked} in {summary}");
        }
    }

    #[test]
    fn merge_restores_stored_secrets_when_frontend_left_blank() {
        let stored = cfg_with_secrets();
        let mut incoming = sanitize_for_frontend(&stored);
        merge_secrets_from_stored(&mut incoming, &stored);
        assert_eq!(incoming.ocr_remote_key, "ocr-secret");
        assert_eq!(incoming.providers[1].api_key, "sk-test-123");
        assert!(incoming.has_ocr_remote_key);
        assert!(incoming.providers[1].has_api_key);
        assert_eq!(incoming.sync_token, "github_pat_secret-token");
        assert!(incoming.has_sync_token);
        assert_eq!(incoming.sync_password, "sync-encryption-password");
        assert!(incoming.has_sync_password);
    }

    #[test]
    fn merge_forgets_sync_password_when_remember_turned_off() {
        let stored = cfg_with_secrets();
        let mut incoming = sanitize_for_frontend(&stored);
        incoming.sync_remember_password = false;
        merge_secrets_from_stored(&mut incoming, &stored);
        assert!(incoming.sync_password.is_empty());
        assert!(!incoming.has_sync_password);
        // The PAT is unaffected by the remember-password toggle.
        assert_eq!(incoming.sync_token, "github_pat_secret-token");
    }

    #[test]
    fn merge_clears_sync_token_when_removed() {
        let stored = cfg_with_secrets();
        let mut incoming = sanitize_for_frontend(&stored);
        incoming.has_sync_token = false;
        merge_secrets_from_stored(&mut incoming, &stored);
        assert!(incoming.sync_token.is_empty());
        assert!(!incoming.has_sync_token);
    }

    #[test]
    fn merge_keeps_new_key_and_clears_flag_when_removed() {
        let stored = cfg_with_secrets();
        let mut incoming = sanitize_for_frontend(&stored);
        incoming.providers[1].api_key = "sk-new".into();
        // User cleared the OCR key: blank + flag false must not resurrect the stored one.
        incoming.has_ocr_remote_key = false;
        merge_secrets_from_stored(&mut incoming, &stored);
        assert_eq!(incoming.providers[1].api_key, "sk-new");
        assert!(incoming.ocr_remote_key.is_empty());
        assert!(!incoming.has_ocr_remote_key);
    }

    #[test]
    fn default_config_is_offline_first() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.active_provider_id, "hunyuan-local");
        assert_eq!(cfg.ocr_engine, OcrEngineKind::RapidOcr);
        assert!(cfg
            .providers
            .iter()
            .all(|p| p.api_key.is_empty() || p.api_key == "ollama"));
    }

    #[test]
    fn missing_fields_deserialize_to_defaults() {
        // Older config files lack newer fields; serde defaults must fill them.
        let json = r#"{
            "activeProviderId": "openai-default",
            "sourceLang": "auto",
            "targetLang": "en",
            "clipboardWatch": false,
            "autoHideOnBlur": true,
            "launchAtStartup": false,
            "shortcuts": {"screenshot": "Alt+Q", "selection": "Alt+D", "toggleWindow": "Alt+Space"},
            "providers": []
        }"#;
        let cfg: AppConfig = serde_json::from_str(json).unwrap();
        assert!(cfg.mouse_selection_translate);
        // Sync fields default to "not set up" for pre-sync configs.
        assert!(cfg.sync_repo.is_empty());
        assert!(cfg.sync_token.is_empty());
        assert!(!cfg.has_sync_token);
        assert!(!cfg.sync_auto_pull);
        assert!(!cfg.sync_remember_password);
        assert!(cfg.sync_password.is_empty());
        assert_eq!(cfg.sync_last_at, None);
        assert_eq!(cfg.ocr_remote_url, default_ocr_remote_url());
        assert_eq!(cfg.selection_mode, SelectionMode::Toolbar);
        assert!(cfg.show_explain && cfg.show_polish && cfg.show_summarize && cfg.show_speak);
    }

    #[test]
    fn stored_selection_mode_is_not_overridden_by_new_default() {
        // Existing installs keep their chosen mode; only fresh installs
        // (or configs missing the field) get the Toolbar default.
        let json = r#"{
            "activeProviderId": "openai-default",
            "sourceLang": "auto",
            "targetLang": "en",
            "selectionMode": "badge",
            "showSpeak": false,
            "clipboardWatch": false,
            "autoHideOnBlur": true,
            "launchAtStartup": false,
            "shortcuts": {"screenshot": "Alt+Q", "selection": "Alt+D", "toggleWindow": "Alt+Space"},
            "providers": []
        }"#;
        let cfg: AppConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.selection_mode, SelectionMode::Badge);
        assert!(!cfg.show_speak);
        assert!(cfg.show_explain);
    }

    #[test]
    fn enabled_quick_actions_always_keeps_translate_and_copy() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.enabled_quick_actions().len(), 6);
        cfg.show_explain = false;
        cfg.show_polish = false;
        cfg.show_summarize = false;
        cfg.show_speak = false;
        assert_eq!(
            cfg.enabled_quick_actions(),
            vec![QuickAction::Translate, QuickAction::Copy]
        );
        cfg.show_summarize = true;
        assert_eq!(
            cfg.enabled_quick_actions(),
            vec![
                QuickAction::Translate,
                QuickAction::Copy,
                QuickAction::Summarize
            ]
        );
    }

    #[test]
    fn legacy_dir_migration_moves_config_and_models() {
        let base = std::env::temp_dir().join(format!(
            "yida-migrate-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let legacy = base.join(LEGACY_IDENTIFIER);
        let new_dir = base.join("com.seerking.yida");
        fs::create_dir_all(legacy.join("models")).unwrap();
        fs::create_dir_all(legacy.join("logs")).unwrap();
        fs::create_dir_all(new_dir.join("logs")).unwrap();
        fs::write(legacy.join("config.json"), "{\"legacy\":true}").unwrap();
        fs::write(legacy.join("models/model.gguf"), "weights").unwrap();
        fs::write(legacy.join("logs/yida.log"), "old").unwrap();
        fs::write(new_dir.join("logs/yida.log"), "new").unwrap();

        assert!(migrate_legacy_dir(&new_dir) >= 2);
        assert_eq!(
            fs::read_to_string(new_dir.join("config.json")).unwrap(),
            "{\"legacy\":true}"
        );
        assert!(new_dir.join("models/model.gguf").exists());
        // Existing new-dir files win over legacy ones.
        assert_eq!(
            fs::read_to_string(new_dir.join("logs/yida.log")).unwrap(),
            "new"
        );
        // Second run is a no-op once the new config exists.
        assert_eq!(migrate_legacy_dir(&new_dir), 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_dir_migration_skips_without_legacy_config() {
        let base = std::env::temp_dir().join(format!(
            "yida-migrate-none-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let new_dir = base.join("com.seerking.yida");
        fs::create_dir_all(&new_dir).unwrap();
        assert_eq!(migrate_legacy_dir(&new_dir), 0);
        let _ = fs::remove_dir_all(&base);
    }
}
