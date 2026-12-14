use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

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
    /// Show a lightweight non-activating icon near cursor; click to translate (default)
    Badge,
    /// Immediately copy & open translator window on drag/double-click
    Auto,
    /// Disable mouse hook; only translate via global shortcut
    ShortcutOnly,
}

impl Default for SelectionMode {
    fn default() -> Self {
        Self::Badge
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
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
    #[serde(default)]
    pub screenshot_mode: ScreenshotMode,
    #[serde(default)]
    pub ocr_engine: OcrEngineKind,
    #[serde(default = "default_ocr_remote_url")]
    pub ocr_remote_url: String,
    #[serde(default)]
    pub ocr_remote_key: String,
    #[serde(default)]
    pub excluded_apps: Vec<String>,
    #[serde(default)]
    pub auto_unwrap_lines: bool,
    pub clipboard_watch: bool,
    pub auto_hide_on_blur: bool,
    pub launch_at_startup: bool,
    pub shortcuts: ShortcutConfig,
    pub providers: Vec<ProviderConfig>,
}

pub fn default_hunyuan_provider() -> ProviderConfig {
    ProviderConfig {
        id: "hunyuan-local".into(),
        name: "混元离线 HY-MT1.5-1.8B".into(),
        kind: ProviderKind::LocalHunyuan,
        enabled: true,
        base_url: "local://hunyuan".into(),
        api_key: String::new(),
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
            selection_mode: SelectionMode::Badge,
            screenshot_mode: ScreenshotMode::Adjustable,
            ocr_engine: OcrEngineKind::RapidOcr,
            ocr_remote_url: default_ocr_remote_url(),
            ocr_remote_key: String::new(),
            excluded_apps: Vec::new(),
            auto_unwrap_lines: false,
            clipboard_watch: false,
            auto_hide_on_blur: true,
            launch_at_startup: false,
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
                    model: "gpt-4o-mini".into(),
                    system_prompt: Some(
                        "You are SnapTrans, a precise and natural translator. Translate the user's text directly into the target language without extra explanation.".into(),
                    ),
                },
                ProviderConfig {
                    id: "ollama-local".into(),
                    name: "Ollama 本地模型".into(),
                    kind: ProviderKind::OpenaiCompatible,
                    enabled: true,
                    base_url: "http://127.0.0.1:11434/v1".into(),
                    api_key: "ollama".into(),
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
                    model: "default".into(),
                    system_prompt: None,
                },
            ],
        }
    }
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

    // Decrypt DPAPI-protected API keys in memory; preserve raw ciphertext if decryption fails
    let undecryptable = UNDECRYPTABLE_KEYS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut map) = undecryptable.lock() {
        map.clear();
        for p in &mut cfg.providers {
            if !p.api_key.is_empty() {
                match security::decrypt_secret(&p.api_key) {
                    Ok(plain) => p.api_key = plain,
                    Err(_) => {
                        map.insert(p.id.clone(), p.api_key.clone());
                        p.api_key.clear();
                    }
                }
            }
        }
        if !cfg.ocr_remote_key.is_empty() {
            match security::decrypt_secret(&cfg.ocr_remote_key) {
                Ok(plain) => cfg.ocr_remote_key = plain,
                Err(_) => {
                    map.insert("__ocr_remote_key__".into(), cfg.ocr_remote_key.clone());
                    cfg.ocr_remote_key.clear();
                }
            }
        }
    }

    if !cfg.providers.iter().any(|p| p.kind == ProviderKind::LocalHunyuan) {
        cfg.providers.insert(0, default_hunyuan_provider());
    }

    cfg
}

pub fn save_config(app: &AppHandle, config: &AppConfig) -> Result<(), String> {
    let _write_guard = CONFIG_WRITE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|e| format!("配置写锁异常: {e}"))?;

    let path = config_file_path(app)?;

    // Encrypt API keys via Windows DPAPI before writing to disk; fail fast instead of writing plaintext
    let mut persisted = config.clone();
    let undecryptable = UNDECRYPTABLE_KEYS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut map) = undecryptable.lock() {
        for p in &mut persisted.providers {
            if p.api_key.is_empty() {
                if let Some(preserved) = map.get(&p.id) {
                    p.api_key = preserved.clone();
                }
            } else {
                p.api_key = security::encrypt_secret(&p.api_key)?;
                map.remove(&p.id);
            }
        }
        if persisted.ocr_remote_key.is_empty() {
            if let Some(preserved) = map.get("__ocr_remote_key__") {
                persisted.ocr_remote_key = preserved.clone();
            }
        } else {
            persisted.ocr_remote_key = security::encrypt_secret(&persisted.ocr_remote_key)?;
            map.remove("__ocr_remote_key__");
        }
    } else {
        for p in &mut persisted.providers {
            if !p.api_key.is_empty() {
                p.api_key = security::encrypt_secret(&p.api_key)?;
            }
        }
        if !persisted.ocr_remote_key.is_empty() {
            persisted.ocr_remote_key = security::encrypt_secret(&persisted.ocr_remote_key)?;
        }
    }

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
