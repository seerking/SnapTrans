import { create } from "zustand";
import {
  DEFAULT_CONFIG,
  type AppConfig,
  type LocalLlmProgressEvent,
  type LocalLlmStatus,
  type ProviderConfig,
  type RapidOcrProgressEvent,
  type RapidOcrStatus,
  type TranslateChunkEvent,
  type UpdateInfo,
  type UpdateProgressEvent,
} from "../types/translator";
import {
  cancelTranslation,
  checkUpdate,
  deleteLocalHunyuanModel,
  deleteRapidOcr,
  downloadAndInstallUpdate,
  getLocalLlmStatus,
  getRapidOcrStatus,
  installLocalHunyuan,
  installRapidOcr,
  loadConfig,
  requestTranslation,
  saveConfig,
  setAlwaysOnTop,
  setAutoHideSuspended,
  startLocalHunyuan,
  stopLocalHunyuan,
  stopRapidOcr,
} from "../services/tauri";

export type ActiveView = "translator" | "settings";

export interface HistoryItem {
  sourceText: string;
  translatedText: string;
  targetLang: string;
}

const HISTORY_STORAGE_KEY = "snaptrans_history_v1";
const MAX_HISTORY_ITEMS = 100;

function loadPersistedHistory(): HistoryItem[] {
  try {
    const raw = localStorage.getItem(HISTORY_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter(
        (x): x is HistoryItem =>
          x &&
          typeof x.sourceText === "string" &&
          typeof x.translatedText === "string" &&
          typeof x.targetLang === "string"
      )
      .slice(-MAX_HISTORY_ITEMS);
  } catch {
    return [];
  }
}

function persistHistory(items: HistoryItem[]): void {
  try {
    localStorage.setItem(
      HISTORY_STORAGE_KEY,
      JSON.stringify(items.slice(-MAX_HISTORY_ITEMS))
    );
  } catch {
    // ignore quota errors
  }
}

function isPredominantlyChinese(text: string): boolean {
  const cleaned = text.replace(/\s+/g, "");
  if (!cleaned.length) return false;
  let cjk = 0;
  for (const ch of cleaned) {
    const code = ch.codePointAt(0) ?? 0;
    if (
      (code >= 0x4e00 && code <= 0x9fff) ||
      (code >= 0x3400 && code <= 0x4dbf)
    ) {
      cjk += 1;
    }
  }
  return cjk / cleaned.length > 0.35;
}

interface AppState {
  config: AppConfig;
  configLoaded: boolean;
  activeView: ActiveView;
  pinned: boolean;
  sourceText: string;
  translatedText: string;
  effectiveTargetLang: string | null;
  autoFlippedLabel: string | null;
  isTranslating: boolean;
  errorMessage: string | null;
  activeRequestId: string | null;

  history: HistoryItem[];
  historyIndex: number;

  updateInfo: UpdateInfo | null;
  checkingUpdate: boolean;
  updateProgress: UpdateProgressEvent | null;
  updateError: string | null;

  localLlmStatus: LocalLlmStatus | null;
  localLlmBusy: boolean;
  localLlmProgress: LocalLlmProgressEvent | null;
  localLlmError: string | null;

  rapidOcrStatus: RapidOcrStatus | null;
  rapidOcrBusy: boolean;
  rapidOcrProgress: RapidOcrProgressEvent | null;
  rapidOcrError: string | null;

  init: () => Promise<void>;
  syncConfig: (config: AppConfig) => void;
  setActiveView: (view: ActiveView) => void;
  togglePinned: () => Promise<void>;
  setSourceText: (text: string) => void;
  setSourceLang: (lang: string) => Promise<void>;
  setTargetLang: (lang: string) => Promise<void>;
  swapLanguages: () => Promise<void>;
  setActiveProvider: (providerId: string, autoTranslate?: boolean) => Promise<void>;
  updateConfig: (partial: Partial<AppConfig>) => Promise<void>;
  upsertProvider: (provider: ProviderConfig) => Promise<void>;
  removeProvider: (providerId: string) => Promise<void>;
  translate: (overrideText?: string) => Promise<void>;
  stopTranslation: () => Promise<void>;
  handleChunkEvent: (event: TranslateChunkEvent) => void;
  setErrorMessage: (message: string | null) => void;
  clear: () => void;
  navigateHistory: (delta: -1 | 1) => void;
  selectHistoryItem: (index: number) => void;
  clearHistory: () => void;

  checkForUpdates: (silent?: boolean) => Promise<void>;
  installUpdate: () => Promise<void>;
  setUpdateProgress: (progress: UpdateProgressEvent | null) => void;

  refreshLocalLlmStatus: () => Promise<void>;
  installHunyuan: (mirror: "hf_mirror" | "huggingface") => Promise<void>;
  startHunyuan: () => Promise<void>;
  stopHunyuan: () => Promise<void>;
  deleteHunyuan: () => Promise<void>;
  setLocalLlmProgress: (progress: LocalLlmProgressEvent | null) => void;
  setLocalLlmStatus: (status: LocalLlmStatus) => void;

  refreshRapidOcrStatus: () => Promise<void>;
  installRapidOcrEngine: (mirror: "github" | "gh_proxy") => Promise<void>;
  stopRapidOcrEngine: () => Promise<void>;
  deleteRapidOcrEngine: () => Promise<void>;
  setRapidOcrProgress: (progress: RapidOcrProgressEvent | null) => void;
  setRapidOcrStatus: (status: RapidOcrStatus) => void;
}

const initialHistory = loadPersistedHistory();

export const useAppStore = create<AppState>((set, get) => ({
  config: DEFAULT_CONFIG,
  configLoaded: false,
  activeView: "translator",
  pinned: false,
  sourceText: "",
  translatedText: "",
  effectiveTargetLang: null,
  autoFlippedLabel: null,
  isTranslating: false,
  errorMessage: null,
  activeRequestId: null,

  history: initialHistory,
  historyIndex: initialHistory.length - 1,

  updateInfo: null,
  checkingUpdate: false,
  updateProgress: null,
  updateError: null,

  localLlmStatus: null,
  localLlmBusy: false,
  localLlmProgress: null,
  localLlmError: null,

  rapidOcrStatus: null,
  rapidOcrBusy: false,
  rapidOcrProgress: null,
  rapidOcrError: null,

  init: async () => {
    const config = await loadConfig();
    set({ config, configLoaded: true });
    void get().refreshLocalLlmStatus();
    void get().refreshRapidOcrStatus();
    void get().checkForUpdates(true);
  },

  syncConfig: (config) => set({ config }),

  setActiveView: (view) => {
    set({ activeView: view });
    const st = get();
    const keepVisible =
      view === "settings" ||
      st.localLlmBusy ||
      st.rapidOcrBusy ||
      Boolean(st.updateProgress);
    void setAutoHideSuspended(keepVisible);
  },

  togglePinned: async () => {
    const next = !get().pinned;
    set({ pinned: next });
    await setAlwaysOnTop(next);
  },

  setSourceText: (text) => set({ sourceText: text, errorMessage: null }),

  setSourceLang: async (lang) => {
    const next = { ...get().config, sourceLang: lang };
    await saveConfig(next);
    set({ config: next });
  },

  setTargetLang: async (lang) => {
    const next = { ...get().config, targetLang: lang };
    await saveConfig(next);
    set({ config: next });
    if (get().sourceText.trim()) {
      void get().translate();
    }
  },

  swapLanguages: async () => {
    const { sourceLang, targetLang } = get().config;
    const nextSource = targetLang;
    const nextTarget =
      sourceLang === "auto"
        ? targetLang.startsWith("zh")
          ? "en"
          : "zh-CN"
        : sourceLang;
    const next = {
      ...get().config,
      sourceLang: nextSource,
      targetLang: nextTarget,
    };
    await saveConfig(next);
    set({ config: next });
    if (get().sourceText.trim()) {
      void get().translate();
    }
  },

  setActiveProvider: async (providerId, autoTranslate = true) => {
    const next = { ...get().config, activeProviderId: providerId };
    await saveConfig(next);
    set({ config: next, errorMessage: null });
    if (autoTranslate && get().sourceText.trim()) {
      void get().translate();
    }
  },

  updateConfig: async (partial) => {
    const prev = get().config;
    const next = { ...prev, ...partial };
    try {
      await saveConfig(next);
      set({ config: next });
    } catch (err) {
      set({ config: prev });
      throw err;
    }
  },

  upsertProvider: async (provider) => {
    const prev = get().config.providers;
    const exists = prev.some((p) => p.id === provider.id);
    const providers = exists
      ? prev.map((p) => (p.id === provider.id ? provider : p))
      : [...prev, provider];
    const next = { ...get().config, providers };
    await saveConfig(next);
    set({ config: next, errorMessage: null });
  },

  removeProvider: async (providerId) => {
    const providers = get().config.providers.filter((p) => p.id !== providerId);
    const activeProviderId =
      get().config.activeProviderId === providerId
        ? providers[0]?.id ?? ""
        : get().config.activeProviderId;
    const next = { ...get().config, providers, activeProviderId };
    await saveConfig(next);
    set({ config: next });
  },

  translate: async (overrideText) => {
    const text = (overrideText ?? get().sourceText).trim();
    if (!text) return;

    const requestId = `req_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
    const { sourceLang, targetLang, activeProviderId } = get().config;

    // Smart auto-flip: when source is auto, text is predominantly Chinese, and target is Chinese -> flip to English
    let resolvedTarget = targetLang;
    let autoFlippedLabel: string | null = null;
    if (
      sourceLang === "auto" &&
      targetLang.startsWith("zh") &&
      isPredominantlyChinese(text)
    ) {
      resolvedTarget = "en";
      autoFlippedLabel = "自动: 中 → 英";
    }

    set({
      sourceText: overrideText ?? get().sourceText,
      translatedText: "",
      effectiveTargetLang: resolvedTarget,
      autoFlippedLabel,
      isTranslating: true,
      errorMessage: null,
      activeRequestId: requestId,
    });

    try {
      await requestTranslation({
        requestId,
        text,
        sourceLang,
        targetLang: resolvedTarget,
        providerId: activeProviderId,
      });
    } catch (err) {
      if (get().activeRequestId !== requestId) return;
      set({
        isTranslating: false,
        errorMessage: err instanceof Error ? err.message : String(err),
      });
    }
  },

  stopTranslation: async () => {
    const reqId = get().activeRequestId;
    set({ isTranslating: false, activeRequestId: null });
    await cancelTranslation(reqId ?? undefined);
  },

  handleChunkEvent: (event) => {
    if (event.requestId !== get().activeRequestId) return;

    if (event.error) {
      set({
        isTranslating: false,
        errorMessage: event.error,
      });
      return;
    }

    set((state) => {
      const nextTranslated = state.translatedText + event.delta;
      let nextHistory = state.history;
      let nextIndex = state.historyIndex;

      if (event.done && nextTranslated.trim() && state.sourceText.trim()) {
        const entry: HistoryItem = {
          sourceText: state.sourceText,
          translatedText: nextTranslated,
          targetLang: state.effectiveTargetLang ?? state.config.targetLang,
        };
        const deduped = state.history.filter(
          (h) =>
            !(
              h.sourceText === entry.sourceText &&
              h.targetLang === entry.targetLang
            )
        );
        nextHistory = [...deduped, entry].slice(-MAX_HISTORY_ITEMS);
        nextIndex = nextHistory.length - 1;
        persistHistory(nextHistory);
      }

      return {
        translatedText: nextTranslated,
        isTranslating: !event.done,
        history: nextHistory,
        historyIndex: nextIndex,
      };
    });
  },

  setErrorMessage: (message) => {
    if (message === null) {
      set({ errorMessage: null });
      return;
    }
    set({
      errorMessage: message,
      isTranslating: false,
    });
    get().setActiveView("translator");
  },

  clear: () => {
    const reqId = get().activeRequestId;
    void cancelTranslation(reqId ?? undefined);
    set({
      sourceText: "",
      translatedText: "",
      autoFlippedLabel: null,
      errorMessage: null,
      isTranslating: false,
      activeRequestId: null,
    });
  },

  navigateHistory: (delta) => {
    const { history, historyIndex } = get();
    if (!history.length) return;
    const nextIdx = Math.max(0, Math.min(history.length - 1, historyIndex + delta));
    get().selectHistoryItem(nextIdx);
  },

  selectHistoryItem: (index) => {
    const { history, activeRequestId } = get();
    const item = history[index];
    if (!item) return;
    if (activeRequestId) {
      void cancelTranslation(activeRequestId);
    }
    set({
      historyIndex: index,
      sourceText: item.sourceText,
      translatedText: item.translatedText,
      autoFlippedLabel: null,
      activeRequestId: null,
      errorMessage: null,
      isTranslating: false,
    });
  },

  clearHistory: () => {
    persistHistory([]);
    set({ history: [], historyIndex: -1 });
  },

  checkForUpdates: async (silent = false) => {
    if (get().checkingUpdate) return;
    set({ checkingUpdate: true, updateError: silent ? get().updateError : null });
    try {
      const info = await checkUpdate();
      set({ updateInfo: info, checkingUpdate: false });
    } catch (err) {
      set({
        checkingUpdate: false,
        updateError: silent ? null : err instanceof Error ? err.message : String(err),
      });
    }
  },

  installUpdate: async () => {
    const info = get().updateInfo;
    if (!info?.downloadUrl || !info.assetName || get().updateProgress) return;
    set({
      updateError: null,
      updateProgress: { downloaded: 0, total: 0, percent: 0, status: "downloading" },
    });
    void setAutoHideSuspended(true);
    try {
      await downloadAndInstallUpdate(info.downloadUrl, info.assetName);
    } catch (err) {
      set({
        updateProgress: null,
        updateError: err instanceof Error ? err.message : String(err),
      });
      const st = get();
      void setAutoHideSuspended(
        st.activeView === "settings" || st.localLlmBusy || st.rapidOcrBusy
      );
    }
  },

  setUpdateProgress: (progress) => set({ updateProgress: progress }),

  refreshLocalLlmStatus: async () => {
    try {
      const st = await getLocalLlmStatus();
      set({ localLlmStatus: st });
    } catch {
      // ignore in browser preview
    }
  },

  installHunyuan: async (mirror) => {
    if (get().localLlmBusy) return;
    set({
      localLlmBusy: true,
      localLlmError: null,
      localLlmProgress: {
        stage: "runtime",
        downloaded: 0,
        total: 0,
        percent: 0,
        message: "正在初始化下载...",
      },
    });
    void setAutoHideSuspended(true);
    try {
      const st = await installLocalHunyuan(mirror);
      set({ localLlmStatus: st, localLlmProgress: null, localLlmBusy: false });
      await get().setActiveProvider("hunyuan-local", false);
    } catch (err) {
      set({
        localLlmBusy: false,
        localLlmProgress: null,
        localLlmError: err instanceof Error ? err.message : String(err),
      });
    } finally {
      const st = get();
      void setAutoHideSuspended(
        st.activeView === "settings" ||
          st.rapidOcrBusy ||
          Boolean(st.updateProgress)
      );
    }
  },

  startHunyuan: async () => {
    if (get().localLlmBusy) return;
    set({ localLlmBusy: true, localLlmError: null });
    try {
      const st = await startLocalHunyuan();
      set({ localLlmStatus: st, localLlmBusy: false });
    } catch (err) {
      set({
        localLlmBusy: false,
        localLlmError: err instanceof Error ? err.message : String(err),
      });
    }
  },

  stopHunyuan: async () => {
    if (get().localLlmBusy) return;
    set({ localLlmBusy: true, localLlmError: null });
    try {
      const st = await stopLocalHunyuan();
      set({ localLlmStatus: st, localLlmBusy: false });
    } catch (err) {
      set({
        localLlmBusy: false,
        localLlmError: err instanceof Error ? err.message : String(err),
      });
    }
  },

  deleteHunyuan: async () => {
    if (get().localLlmBusy) return;
    set({ localLlmBusy: true, localLlmError: null });
    try {
      const st = await deleteLocalHunyuanModel();
      set({ localLlmStatus: st, localLlmBusy: false });
    } catch (err) {
      set({
        localLlmBusy: false,
        localLlmError: err instanceof Error ? err.message : String(err),
      });
    }
  },

  setLocalLlmProgress: (progress) => set({ localLlmProgress: progress }),
  setLocalLlmStatus: (status) => set({ localLlmStatus: status }),

  refreshRapidOcrStatus: async () => {
    try {
      const st = await getRapidOcrStatus();
      set({ rapidOcrStatus: st });
    } catch {
      // ignore in browser preview
    }
  },

  installRapidOcrEngine: async (mirror) => {
    if (get().rapidOcrBusy) return;
    set({
      rapidOcrBusy: true,
      rapidOcrError: null,
      rapidOcrProgress: {
        stage: "downloading",
        downloaded: 0,
        total: 0,
        percent: 0,
        message: "正在初始化 RapidOCR 下载...",
      },
    });
    void setAutoHideSuspended(true);
    try {
      const st = await installRapidOcr(mirror);
      set({ rapidOcrStatus: st, rapidOcrProgress: null, rapidOcrBusy: false });
      await get().updateConfig({ ocrEngine: "rapid_ocr" });
    } catch (err) {
      set({
        rapidOcrBusy: false,
        rapidOcrProgress: null,
        rapidOcrError: err instanceof Error ? err.message : String(err),
      });
    } finally {
      const st = get();
      void setAutoHideSuspended(
        st.activeView === "settings" ||
          st.localLlmBusy ||
          Boolean(st.updateProgress)
      );
    }
  },

  stopRapidOcrEngine: async () => {
    if (get().rapidOcrBusy) return;
    set({ rapidOcrBusy: true, rapidOcrError: null });
    try {
      const st = await stopRapidOcr();
      set({ rapidOcrStatus: st, rapidOcrBusy: false });
    } catch (err) {
      set({
        rapidOcrBusy: false,
        rapidOcrError: err instanceof Error ? err.message : String(err),
      });
    }
  },

  deleteRapidOcrEngine: async () => {
    if (get().rapidOcrBusy) return;
    set({ rapidOcrBusy: true, rapidOcrError: null });
    try {
      const st = await deleteRapidOcr();
      set({ rapidOcrStatus: st, rapidOcrBusy: false });
    } catch (err) {
      set({
        rapidOcrBusy: false,
        rapidOcrError: err instanceof Error ? err.message : String(err),
      });
    }
  },

  setRapidOcrProgress: (progress) => set({ rapidOcrProgress: progress }),
  setRapidOcrStatus: (status) => set({ rapidOcrStatus: status }),
}));
