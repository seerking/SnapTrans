import { create } from "zustand";
import {
  DEFAULT_CONFIG,
  type AppConfig,
  type ProviderConfig,
  type TranslateChunkEvent,
  type UpdateInfo,
  type UpdateProgressEvent,
} from "../types/translator";
import {
  checkUpdate,
  downloadAndInstallUpdate,
  loadConfig,
  requestTranslation,
  saveConfig,
  setAlwaysOnTop,
} from "../services/tauri";

export type ActiveView = "translator" | "settings";

interface AppState {
  config: AppConfig;
  configLoaded: boolean;
  activeView: ActiveView;
  pinned: boolean;
  sourceText: string;
  translatedText: string;
  isTranslating: boolean;
  errorMessage: string | null;
  activeRequestId: string | null;

  updateInfo: UpdateInfo | null;
  checkingUpdate: boolean;
  updateProgress: UpdateProgressEvent | null;
  updateError: string | null;

  init: () => Promise<void>;
  setActiveView: (view: ActiveView) => void;
  togglePinned: () => Promise<void>;
  setSourceText: (text: string) => void;
  setSourceLang: (lang: string) => Promise<void>;
  setTargetLang: (lang: string) => Promise<void>;
  setActiveProvider: (providerId: string) => Promise<void>;
  updateConfig: (partial: Partial<AppConfig>) => Promise<void>;
  upsertProvider: (provider: ProviderConfig) => Promise<void>;
  removeProvider: (providerId: string) => Promise<void>;
  translate: (overrideText?: string) => Promise<void>;
  handleChunkEvent: (event: TranslateChunkEvent) => void;
  setErrorMessage: (message: string | null) => void;
  clear: () => void;

  checkForUpdates: (silent?: boolean) => Promise<void>;
  installUpdate: () => Promise<void>;
  setUpdateProgress: (progress: UpdateProgressEvent | null) => void;
}

export const useAppStore = create<AppState>((set, get) => ({
  config: DEFAULT_CONFIG,
  configLoaded: false,
  activeView: "translator",
  pinned: false,
  sourceText: "",
  translatedText: "",
  isTranslating: false,
  errorMessage: null,
  activeRequestId: null,

  updateInfo: null,
  checkingUpdate: false,
  updateProgress: null,
  updateError: null,

  init: async () => {
    const config = await loadConfig();
    set({ config, configLoaded: true });
    void get().checkForUpdates(true);
  },

  setActiveView: (view) => set({ activeView: view }),

  togglePinned: async () => {
    const next = !get().pinned;
    set({ pinned: next });
    await setAlwaysOnTop(next);
  },

  setSourceText: (text) => set({ sourceText: text }),

  setSourceLang: async (lang) => {
    const next = { ...get().config, sourceLang: lang };
    set({ config: next });
    await saveConfig(next);
  },

  setTargetLang: async (lang) => {
    const next = { ...get().config, targetLang: lang };
    set({ config: next });
    await saveConfig(next);
    if (get().sourceText.trim()) {
      void get().translate();
    }
  },

  setActiveProvider: async (providerId) => {
    const next = { ...get().config, activeProviderId: providerId };
    set({ config: next });
    await saveConfig(next);
    if (get().sourceText.trim()) {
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
    set({ config: next });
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

    set({
      sourceText: overrideText ?? get().sourceText,
      translatedText: "",
      isTranslating: true,
      errorMessage: null,
      activeRequestId: requestId,
    });

    try {
      await requestTranslation({
        requestId,
        text,
        sourceLang,
        targetLang,
        providerId: activeProviderId,
      });
    } catch (err) {
      set({
        isTranslating: false,
        errorMessage: err instanceof Error ? err.message : String(err),
      });
    }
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

    set((state) => ({
      translatedText: state.translatedText + event.delta,
      isTranslating: !event.done,
    }));
  },

  setErrorMessage: (message) =>
    set({
      errorMessage: message,
      isTranslating: false,
      activeView: "translator",
    }),

  clear: () =>
    set({
      sourceText: "",
      translatedText: "",
      errorMessage: null,
      isTranslating: false,
      activeRequestId: null,
    }),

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
    if (!info?.downloadUrl || !info.assetName) return;
    set({ updateError: null });
    try {
      await downloadAndInstallUpdate(info.downloadUrl, info.assetName);
    } catch (err) {
      set({
        updateProgress: null,
        updateError: err instanceof Error ? err.message : String(err),
      });
    }
  },

  setUpdateProgress: (progress) => set({ updateProgress: progress }),
}));
