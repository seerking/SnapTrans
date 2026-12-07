import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  DEFAULT_CONFIG,
  type AppConfig,
  type LocalLlmProgressEvent,
  type LocalLlmStatus,
  type OcrRegion,
  type ProviderConfig,
  type RapidOcrProgressEvent,
  type RapidOcrStatus,
  type TranslateChunkEvent,
  type UpdateInfo,
  type UpdateProgressEvent,
} from "../types/translator";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

const LOCAL_STORAGE_KEY = "snaptrans_config_v1";

export async function loadConfig(): Promise<AppConfig> {
  if (!isTauriRuntime()) {
    try {
      const raw = localStorage.getItem(LOCAL_STORAGE_KEY);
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

export async function getOverlayMeta(): Promise<{
  physicalWidth: number;
  physicalHeight: number;
} | null> {
  if (!isTauriRuntime()) return null;
  return invoke<{ physicalWidth: number; physicalHeight: number } | null>(
    "get_overlay_meta"
  );
}

export async function showScreenshotOverlay(): Promise<void> {
  if (!isTauriRuntime()) return;
  await invoke("show_screenshot_overlay");
}

export async function fetchScreenshotBmpBlobUrl(): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  const buffer = await invoke<ArrayBuffer>("get_screenshot_bmp");
  const blob = new Blob([buffer], { type: "image/bmp" });
  return URL.createObjectURL(blob);
}

export async function subscribeOverlayActivate(
  handler: (payload: { physicalWidth: number; physicalHeight: number }) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<{ physicalWidth: number; physicalHeight: number }>(
    "overlay:activate",
    (event) => handler(event.payload)
  );
}

export async function subscribeOverlayClear(
  handler: () => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen("overlay:clear", () => handler());
}

export async function captureAndOcrRegion(
  region: OcrRegion,
  copyOnly = false
): Promise<string> {
  if (!isTauriRuntime()) {
    return `[Mock OCR] Region (${region.x}, ${region.y}, ${region.width}x${region.height})`;
  }
  return invoke<string>("capture_and_ocr", { region, copyOnly });
}

export async function triggerSelectionCapture(): Promise<string> {
  if (!isTauriRuntime()) {
    return "SnapTrans makes desktop translation effortless and instant.";
  }
  return invoke<string>("capture_selection_text");
}

export async function checkUpdate(): Promise<UpdateInfo> {
  if (!isTauriRuntime()) {
    return {
      hasUpdate: false,
      currentVersion: "0.2.0",
      latestVersion: "0.2.0",
      releaseNotes: "当前为浏览器预览模式",
      releaseUrl: "https://github.com/seerking/SnapTrans/releases",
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
        new CustomEvent<TranslateChunkEvent>("snaptrans:chunk", {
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

export async function subscribeTranslateChunks(
  handler: (event: TranslateChunkEvent) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    const listener = (ev: Event) => {
      handler((ev as CustomEvent<TranslateChunkEvent>).detail);
    };
    window.addEventListener("snaptrans:chunk", listener);
    return () => window.removeEventListener("snaptrans:chunk", listener);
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
  return listen<string>("snaptrans:incoming-text", (event) => {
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
  return listen<string>("snaptrans:error", (event) => {
    handler(event.payload);
  });
}

export async function subscribeOpenSettings(
  handler: () => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen("snaptrans:open-settings", () => handler());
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
