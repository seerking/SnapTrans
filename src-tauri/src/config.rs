use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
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

    for p in &mut incoming.providers {
        if p.api_key.trim().is_empty() && p.has_api_key {
            if let Some(prev) = stored.providers.iter().find(|s| s.id == p.id) {
                p.api_key = prev.api_key.clone();
            }
        }
        p.has_api_key = !p.api_key.trim().is_empty();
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

    cfg.has_ocr_remote_key = !cfg.ocr_remote_key.trim().is_empty();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with_secrets() -> AppConfig {
        let mut cfg = AppConfig::default();
        cfg.ocr_remote_key = "ocr-secret".into();
        cfg.providers[1].api_key = "sk-test-123".into();
        cfg
    }

    #[test]
    fn sanitize_strips_keys_and_sets_flags() {
        let out = sanitize_for_frontend(&cfg_with_secrets());
        assert!(out.ocr_remote_key.is_empty());
        assert!(out.has_ocr_remote_key);
        assert!(out.providers[1].api_key.is_empty());
        assert!(out.providers[1].has_api_key);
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
        assert!(summary.contains("model: gpt-4o-mini"), "{summary}");
        // …secrets and private content are not.
        for leaked in [
            "sk-test-123",
            "ocr-secret",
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
}
