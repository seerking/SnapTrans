export type ProviderKind = "openai_compatible" | "deepl" | "local_hunyuan";
export type SelectionMode =
  | "toolbar"
  | "badge"
  | "radial"
  | "auto"
  | "shortcut_only";
export type ScreenshotMode = "adjustable" | "instant";
export type OcrEngineKind = "rapid_ocr" | "windows_ocr" | "remote_ocr";
export type ThemeMode = "system" | "light" | "dark";
export type QuickAction =
  | "translate"
  | "copy"
  | "explain"
  | "polish"
  | "summarize"
  | "speak";
export type SettingsTab = "offline" | "shortcuts" | "providers";

export interface IncomingActionEvent {
  text: string;
  action: QuickAction;
}

export interface ProviderConfig {
  id: string;
  name: string;
  kind: ProviderKind;
  enabled: boolean;
  baseUrl: string;
  apiKey: string;
  hasApiKey?: boolean;
  model: string;
  systemPrompt?: string;
}

export interface ShortcutConfig {
  screenshot: string;
  selection: string;
  toggleWindow: string;
}

export interface AppConfig {
  activeProviderId: string;
  sourceLang: string;
  targetLang: string;
  mouseSelectionTranslate: boolean;
  selectionMode: SelectionMode;
  /** Optional quick actions; translate + copy always shown. Absent = true. */
  showExplain?: boolean;
  showPolish?: boolean;
  showSummarize?: boolean;
  showSpeak?: boolean;
  screenshotMode: ScreenshotMode;
  ocrEngine: OcrEngineKind;
  ocrRemoteUrl?: string;
  ocrRemoteKey?: string;
  hasOcrRemoteKey?: boolean;
  themeMode?: ThemeMode;
  excludedApps: string[];
  autoUnwrapLines: boolean;
  clipboardWatch: boolean;
  autoHideOnBlur: boolean;
  launchAtStartup: boolean;
  shortcuts: ShortcutConfig;
  providers: ProviderConfig[];
  /** GitHub config sync: private repo slug `owner/repo`. */
  syncRepo?: string;
  /** Fine-grained PAT; only ever sent to the backend, never received back. */
  syncToken?: string;
  hasSyncToken?: boolean;
  syncAutoPull?: boolean;
  /** Opt-in: remember the sync encryption password on this machine. */
  syncRememberPassword?: boolean;
  syncPassword?: string;
  hasSyncPassword?: boolean;
  /** Epoch milliseconds of the last successful upload/download. */
  syncLastAt?: number | null;
  /** GitHub login from Device Flow sign-in (empty for manual PAT). */
  syncGithubLogin?: string;
  syncGithubAvatar?: string;
  /** "oauth" | "pat" | "" */
  syncAuthMethod?: string;
}

/** Result of the `sync_status` command. */
export interface SyncStatus {
  repo: string;
  hasToken: boolean;
  autoPull: boolean;
  rememberPassword: boolean;
  hasSavedPassword: boolean;
  lastAt?: number | null;
  githubLogin?: string;
  githubAvatar?: string;
  authMethod?: string;
}

/** Device Flow start: show `userCode`, browser opens verificationUri. */
export interface DeviceLoginStart {
  userCode: string;
  verificationUri: string;
  expiresIn: number;
  interval: number;
}

export interface DeviceLoginPoll {
  status: "pending" | "slow_down" | "authorized";
  interval?: number | null;
  login?: string | null;
  avatarUrl?: string | null;
  repo?: string | null;
  config?: AppConfig | null;
}

/** Structured IPC error from the Rust side (`crate::error::AppError`). */
export type AppErrorCode =
  | "network"
  | "auth"
  | "engine"
  | "config"
  | "download"
  | "io"
  | "internal";

export interface IpcError {
  code: AppErrorCode | string;
  message: string;
}

export interface TranslateChunkEvent {
  requestId: string;
  delta: string;
  done: boolean;
  error?: IpcError | string;
}

export interface OcrRegion {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface UpdateInfo {
  hasUpdate: boolean;
  currentVersion: string;
  latestVersion: string;
  releaseNotes: string;
  releaseUrl: string;
  downloadUrl?: string;
  assetName?: string;
  assetSize?: number;
}

export interface UpdateProgressEvent {
  downloaded: number;
  total: number;
  percent: number;
  status: "downloading" | "installing" | "error" | string;
}

export interface LocalLlmStatus {
  runtimeInstalled: boolean;
  modelInstalled: boolean;
  modelSizeBytes: number;
  serverRunning: boolean;
  serverPort?: number;
  modelName: string;
}

export interface LocalLlmProgressEvent {
  stage: "runtime" | "extracting" | "model" | "done" | string;
  downloaded: number;
  total: number;
  percent: number;
  message: string;
}

export interface RapidOcrStatus {
  installed: boolean;
  running: boolean;
  dirSizeBytes: number;
}

export interface RapidOcrProgressEvent {
  stage: "downloading" | "extracting" | "done" | string;
  downloaded: number;
  total: number;
  percent: number;
  message: string;
}

export const LANGUAGES = [
  { code: "auto", label: "自动检测" },
  { code: "zh-CN", label: "简体中文" },
  { code: "zh-TW", label: "繁體中文" },
  { code: "en", label: "English" },
  { code: "ja", label: "日本語" },
  { code: "ko", label: "한국어" },
  { code: "fr", label: "Français" },
  { code: "de", label: "Deutsch" },
  { code: "es", label: "Español" },
  { code: "ru", label: "Русский" },
  { code: "pt", label: "Português" },
  { code: "it", label: "Italiano" },
  { code: "ar", label: "العربية" },
  { code: "th", label: "ไทย" },
  { code: "vi", label: "Tiếng Việt" },
  { code: "id", label: "Bahasa Indonesia" },
  { code: "nl", label: "Nederlands" },
] as const;

export const DEFAULT_CONFIG: AppConfig = {
  activeProviderId: "hunyuan-local",
  sourceLang: "auto",
  targetLang: "zh-CN",
  mouseSelectionTranslate: true,
  selectionMode: "toolbar",
  showExplain: true,
  showPolish: true,
  showSummarize: true,
  showSpeak: true,
  screenshotMode: "adjustable",
  ocrEngine: "rapid_ocr",
  ocrRemoteUrl: "https://ocr.0910.men",
  ocrRemoteKey: "",
  hasOcrRemoteKey: false,
  themeMode: "system",
  excludedApps: [],
  autoUnwrapLines: false,
  clipboardWatch: false,
  autoHideOnBlur: true,
  launchAtStartup: false,
  syncRepo: "",
  syncToken: "",
  hasSyncToken: false,
  syncAutoPull: false,
  syncRememberPassword: false,
  syncPassword: "",
  hasSyncPassword: false,
  syncLastAt: null,
  syncGithubLogin: "",
  syncGithubAvatar: "",
  syncAuthMethod: "",
  shortcuts: {
    screenshot: "Alt+Q",
    selection: "Alt+D",
    toggleWindow: "Alt+Space",
  },
  providers: [
    {
      id: "hunyuan-local",
      name: "混元离线 HY-MT1.5-1.8B",
      kind: "local_hunyuan",
      enabled: true,
      baseUrl: "local://hunyuan",
      apiKey: "",
      model: "HY-MT1.5-1.8B-Q4_K_M",
    },
    {
      id: "openai-default",
      name: "OpenAI / 兼容大模型",
      kind: "openai_compatible",
      enabled: true,
      baseUrl: "https://api.openai.com/v1",
      apiKey: "",
      model: "gpt-4o-mini",
      systemPrompt:
        "You are SnapTrans, a precise and natural translator. Translate the user's text directly into the target language without extra explanation.",
    },
    {
      id: "ollama-local",
      name: "Ollama 本地模型",
      kind: "openai_compatible",
      enabled: true,
      baseUrl: "http://127.0.0.1:11434/v1",
      apiKey: "ollama",
      model: "qwen2.5:7b",
      systemPrompt:
        "Translate the user's text accurately and naturally into the target language. Output only the translation.",
    },
    {
      id: "deepl-default",
      name: "DeepL API",
      kind: "deepl",
      enabled: true,
      baseUrl: "https://api-free.deepl.com/v2/translate",
      apiKey: "",
      model: "default",
    },
  ],
};
