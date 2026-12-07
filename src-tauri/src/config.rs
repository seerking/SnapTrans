use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

use crate::security;

fn default_true() -> bool {
    true
}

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
}

impl Default for OcrEngineKind {
    fn default() -> Self {
        Self::RapidOcr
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
    pub ocr_engine: OcrEngineKind,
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
            ocr_engine: OcrEngineKind::RapidOcr,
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

    // Decrypt DPAPI-protected API keys in memory
    for p in &mut cfg.providers {
        if !p.api_key.is_empty() {
            p.api_key = security::decrypt_secret(&p.api_key);
        }
    }

    if !cfg.providers.iter().any(|p| p.kind == ProviderKind::LocalHunyuan) {
        cfg.providers.insert(0, default_hunyuan_provider());
    }

    cfg
}

pub fn save_config(app: &AppHandle, config: &AppConfig) -> Result<(), String> {
    let path = config_file_path(app)?;

    // Encrypt API keys via Windows DPAPI before writing to disk
    let mut persisted = config.clone();
    for p in &mut persisted.providers {
        if !p.api_key.is_empty() {
            p.api_key = security::encrypt_secret(&p.api_key);
        }
    }

    let raw = serde_json::to_string_pretty(&persisted)
        .map_err(|e| format!("Failed to serialize config: {e}"))?;
    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, raw).map_err(|e| format!("Failed to write temp config: {e}"))?;
    fs::rename(&tmp_path, &path).map_err(|e| format!("Failed to commit config: {e}"))
}
