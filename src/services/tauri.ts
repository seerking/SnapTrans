import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  DEFAULT_CONFIG,
  type AppConfig,
  type IncomingActionEvent,
  type LocalLlmProgressEvent,
  type LocalLlmStatus,
  type ProviderConfig,
  type QuickAction,
  type RapidOcrProgressEvent,
  type RapidOcrStatus,
  type SyncStatus,
  type DeviceLoginStart,
  type DeviceLoginPoll,
  type TranslateChunkEvent,
  type UpdateInfo,
  type UpdateProgressEvent,
} from "../types/translator";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

const LOCAL_STORAGE_KEY = "yida_config_v1";
const LEGACY_LOCAL_STORAGE_KEY = "snaptrans_config_v1";

export async function loadConfig(): Promise<AppConfig> {
  if (!isTauriRuntime()) {
    try {
      const raw =
        localStorage.getItem(LOCAL_STORAGE_KEY) ??
        localStorage.getItem(LEGACY_LOCAL_STORAGE_KEY);
      return raw ? { ...DEFAULT_CONFIG, ...JSON.parse(raw) } : DEFAULT_CONFIG;
    } catch {
      return DEFAULT_CONFIG;
    }
  }
  return invoke<AppConfig>("get_config");
}

export async function saveConfig(config: AppConfig): Promise<void> {
  if (!isTauriRuntime()) {
    localStorage.setItem(LOCAL_STORAGE_KEY, JSON.stringify(config));
    return;
  }
  await invoke("save_config", { config });
}

export async function suspendShortcuts(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("suspend_shortcuts");
}

export async function resumeShortcuts(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("resume_shortcuts");
}

export async function setAlwaysOnTop(pinned: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_window_pinned", { pinned });
}

export async function hideCurrentWindow(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("hide_main_window");
}

export async function setAutoHideSuspended(suspended: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_auto_hide_suspended", { suspended });
}

export async function writeClipboardText(text: string): Promise<void> {
  if (!isTauriRuntime()) {
    await navigator.clipboard.writeText(text);
    return;
  }
  await invoke("write_clipboard_text", { text });
}

export async function pasteTextToActiveWindow(text: string): Promise<void> {
  if (!isTauriRuntime()) {
    await navigator.clipboard.writeText(text);
    return;
  }
  await invoke("paste_text_to_active_window", { text });
}

export async function cancelTranslation(requestId?: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("cancel_translation", { requestId: requestId ?? null });
}

export async function startScreenshotCapture(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("open_screenshot_overlay");
}

export async function closeScreenshotOverlay(): Promise<void> {
  if (!isTauriRuntime()) {
    window.close();
    return;
  }
  await invoke("close_screenshot_overlay");
}

export async function setTriggerHoverPaused(paused: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("set_trigger_hover_paused", { paused });
}

export async function checkUpdate(): Promise<UpdateInfo> {
  if (!isTauriRuntime()) {
    return {
      hasUpdate: false,
      currentVersion: "0.8.3",
      latestVersion: "0.8.3",
      releaseNotes: "当前为浏览器预览模式",
      releaseUrl: "https://github.com/seerking/Yida/releases",
    };
  }
  return invoke<UpdateInfo>("check_update");
}

export async function downloadAndInstallUpdate(
  downloadUrl: string,
  assetName: string
): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("download_and_install_update", { downloadUrl, assetName });
}

export async function requestTranslation(params: {
  requestId: string;
  text: string;
  sourceLang: string;
  targetLang: string;
  providerId: string;
}): Promise<void> {
  if (!isTauriRuntime()) {
    const demoText = `【预览模式译文 → ${params.targetLang}】\n${params.text}`;
    let i = 0;
    const timer = window.setInterval(() => {
      i += 4;
      const delta = demoText.slice(i - 4, i);
      const done = i >= demoText.length;
      window.dispatchEvent(
        new CustomEvent<TranslateChunkEvent>("yida:chunk", {
          detail: { requestId: params.requestId, delta, done },
        })
      );
      if (done) window.clearInterval(timer);
    }, 35);
    return;
  }

  await invoke("translate_text_stream", {
    requestId: params.requestId,
    text: params.text,
    sourceLang: params.sourceLang,
    targetLang: params.targetLang,
    providerId: params.providerId,
  });
}

export async function requestRefinement(params: {
  requestId: string;
  sourceText: string;
  previousResult: string;
  instruction: string;
  targetLang: string;
  providerId: string;
}): Promise<void> {
  if (!isTauriRuntime()) {
    const demoText = `【精调预览：${params.instruction}】\n${params.previousResult}`;
    let i = 0;
    const timer = window.setInterval(() => {
      i += 4;
      const delta = demoText.slice(i - 4, i);
      const done = i >= demoText.length;
      window.dispatchEvent(
        new CustomEvent<TranslateChunkEvent>("yida:chunk", {
          detail: { requestId: params.requestId, delta, done },
        })
      );
      if (done) window.clearInterval(timer);
    }, 35);
    return;
  }

  await invoke("refine_translation_stream", {
    requestId: params.requestId,
    sourceText: params.sourceText,
    previousResult: params.previousResult,
    instruction: params.instruction,
    targetLang: params.targetLang,
    providerId: params.providerId,
  });
}

export async function requestQuickAction(params: {
  requestId: string;
  text: string;
  action: QuickAction;
  targetLang: string;
  providerId: string;
}): Promise<void> {
  if (!isTauriRuntime()) {
    const demoText = `【动作预览：${params.action}】\n${params.text}`;
    let i = 0;
    const timer = window.setInterval(() => {
      i += 4;
      const delta = demoText.slice(i - 4, i);
      const done = i >= demoText.length;
      window.dispatchEvent(
        new CustomEvent<TranslateChunkEvent>("yida:chunk", {
          detail: { requestId: params.requestId, delta, done },
        })
      );
      if (done) window.clearInterval(timer);
    }, 35);
    return;
  }

  await invoke("run_action_stream", {
    requestId: params.requestId,
    text: params.text,
    action: params.action,
    targetLang: params.targetLang,
    providerId: params.providerId,
  });
}

export async function subscribeTranslateChunks(
  handler: (event: TranslateChunkEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    const listener = (ev: Event) => {
      handler((ev as CustomEvent<TranslateChunkEvent>).detail);
    };
    window.addEventListener("yida:chunk", listener);
    return () => window.removeEventListener("yida:chunk", listener);
  }
  return listen<TranslateChunkEvent>("translate:chunk", (event) => {
    handler(event.payload);
  });
}

export async function subscribeIncomingText(
  handler: (text: string) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<string>("yida:incoming-text", (event) => {
    handler(event.payload);
  });
}

export async function subscribeIncomingAction(
  handler: (event: IncomingActionEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<IncomingActionEvent>("yida:incoming-action", (event) => {
    handler(event.payload);
  });
}

export async function subscribeSpeakText(
  handler: (text: string) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<string>("yida:speak-text", (event) => {
    handler(event.payload);
  });
}

export async function subscribeUpdateProgress(
  handler: (event: UpdateProgressEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<UpdateProgressEvent>("update:progress", (event) => {
    handler(event.payload);
  });
}

export async function subscribeSystemError(
  handler: (message: string) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<string>("yida:error", (event) => {
    handler(event.payload);
  });
}

export async function subscribeOpenSettings(
  handler: () => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen("yida:open-settings", () => handler());
}

export async function subscribeConfigUpdated(
  handler: (config: AppConfig) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<AppConfig>("config:updated", (event) => {
    handler(event.payload);
  });
}

export async function getLocalLlmStatus(): Promise<LocalLlmStatus> {
  if (!isTauriRuntime()) {
    return {
      runtimeInstalled: false,
      modelInstalled: false,
      modelSizeBytes: 0,
      serverRunning: false,
      modelName: "HY-MT1.5-1.8B-Q4_K_M.gguf",
    };
  }
  return invoke<LocalLlmStatus>("get_local_llm_status");
}

export async function installLocalHunyuan(
  mirror: "hf_mirror" | "huggingface"
): Promise<LocalLlmStatus> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持下载离线模型");
  }
  return invoke<LocalLlmStatus>("install_local_hunyuan", { mirror });
}

export async function startLocalHunyuan(): Promise<LocalLlmStatus> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持启动离线模型");
  }
  return invoke<LocalLlmStatus>("start_local_hunyuan");
}

export async function stopLocalHunyuan(): Promise<LocalLlmStatus> {
  if (!isTauriRuntime()) {
    return getLocalLlmStatus();
  }
  return invoke<LocalLlmStatus>("stop_local_hunyuan");
}

export async function deleteLocalHunyuanModel(): Promise<LocalLlmStatus> {
  if (!isTauriRuntime()) {
    return getLocalLlmStatus();
  }
  return invoke<LocalLlmStatus>("delete_local_hunyuan_model");
}

export async function subscribeLocalLlmProgress(
  handler: (event: LocalLlmProgressEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<LocalLlmProgressEvent>("local_llm:progress", (event) => {
    handler(event.payload);
  });
}

export async function subscribeLocalLlmStatus(
  handler: (status: LocalLlmStatus) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<LocalLlmStatus>("local_llm:status", (event) => {
    handler(event.payload);
  });
}

export async function testProviderConnection(
  provider: ProviderConfig
): Promise<string> {
  if (!isTauriRuntime()) {
    return "预览模式：连接正常 (12 ms)";
  }
  return invoke<string>("test_provider_connection", { provider });
}

export async function getRapidOcrStatus(): Promise<RapidOcrStatus> {
  if (!isTauriRuntime()) {
    return { installed: false, running: false, dirSizeBytes: 0 };
  }
  return invoke<RapidOcrStatus>("get_rapid_ocr_status");
}

export async function installRapidOcr(
  mirror: "github" | "gh_proxy"
): Promise<RapidOcrStatus> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持下载 RapidOCR");
  }
  return invoke<RapidOcrStatus>("install_rapid_ocr", { mirror });
}

export async function stopRapidOcr(): Promise<RapidOcrStatus> {
  if (!isTauriRuntime()) {
    return getRapidOcrStatus();
  }
  return invoke<RapidOcrStatus>("stop_rapid_ocr");
}

export async function deleteRapidOcr(): Promise<RapidOcrStatus> {
  if (!isTauriRuntime()) {
    return getRapidOcrStatus();
  }
  return invoke<RapidOcrStatus>("delete_rapid_ocr");
}

export async function subscribeRapidOcrProgress(
  handler: (event: RapidOcrProgressEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<RapidOcrProgressEvent>("rapid_ocr:progress", (event) => {
    handler(event.payload);
  });
}

export async function subscribeRapidOcrStatus(
  handler: (status: RapidOcrStatus) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<RapidOcrStatus>("rapid_ocr:status", (event) => {
    handler(event.payload);
  });
}

export async function ocrImageBase64(imageBase64: string): Promise<string> {
  if (!isTauriRuntime()) {
    return "【预览模式】已从图片提取示例文字";
  }
  return invoke<string>("ocr_image_base64", { imageBase64 });
}

export interface OcrExtractedEvent {
  text: string;
  copied: boolean;
  copyError?: string | null;
}

export async function subscribeOcrExtracted(
  handler: (event: OcrExtractedEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<OcrExtractedEvent>("yida:ocr-extracted", (event) => {
    handler(event.payload);
  });
}

/**
 * Reports one frontend timing sample (duration only, no content) to
 * the Rust perf registry for the diagnostics summary. Metric names
 * are allow-listed on the Rust side.
 */
export async function reportPerfSample(
  metric: string,
  elapsedMs: number
): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("record_perf_sample", { metric, elapsedMs });
}

/** Exports a secret-free diagnostics report; resolves to the saved file path. */
export async function exportDiagnostics(): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持导出诊断报告");
  }
  return invoke<string>("export_diagnostics");
}

/**
 * GitHub config sync. The password is passed to the backend for this
 * one call only; it is never stored by the frontend. Both upload and
 * download resolve to the sanitized config so the store can refresh.
 */
export async function syncUpload(password: string): Promise<AppConfig> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持配置同步");
  }
  return invoke<AppConfig>("sync_upload", { password });
}

export async function syncDownload(password: string): Promise<AppConfig> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持配置同步");
  }
  return invoke<AppConfig>("sync_download", { password });
}

export async function getSyncStatus(): Promise<SyncStatus> {
  if (!isTauriRuntime()) {
    return {
      repo: "",
      hasToken: false,
      autoPull: false,
      rememberPassword: false,
      hasSavedPassword: false,
      lastAt: null,
    };
  }
  return invoke<SyncStatus>("sync_status");
}

/** GitHub Device Flow sign-in for config sync. */
export async function githubLoginStart(): Promise<DeviceLoginStart> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持 GitHub 登录");
  }
  return invoke<DeviceLoginStart>("github_login_start");
}

export async function githubLoginPoll(): Promise<DeviceLoginPoll> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持 GitHub 登录");
  }
  return invoke<DeviceLoginPoll>("github_login_poll");
}

export async function githubLoginCancel(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke("github_login_cancel");
  }
}

export async function githubLogout(): Promise<AppConfig> {
  if (!isTauriRuntime()) {
    throw new Error("仅桌面端支持 GitHub 登录");
  }
  return invoke<AppConfig>("github_logout");
}

export async function openGithubDevicePage(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke("open_github_device_page");
  }
}
