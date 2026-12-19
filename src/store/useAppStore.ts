import { create } from "zustand";
import {
  DEFAULT_CONFIG,
  type AppConfig,
  type LocalLlmProgressEvent,
  type LocalLlmStatus,
  type ProviderConfig,
  type QuickAction,
  type RapidOcrProgressEvent,
  type RapidOcrStatus,
  type SettingsTab,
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
  requestQuickAction,
  requestRefinement,
  requestTranslation,
  saveConfig,
  setAlwaysOnTop,
  setAutoHideSuspended,
  startLocalHunyuan,
  stopLocalHunyuan,
  stopRapidOcr,
} from "../services/tauri";
import { unwrapOcrLines, formatIpcError } from "../utils/format";
import {
  findCachedTranslation,
  isPredominantlyChinese,
  loadPersistedHistory,
  persistHistory,
  upsertHistoryEntry,
  type HistoryItem,
  type HistoryKind,
} from "./history";
import { nowMs, recordPerfSince } from "../utils/perf";

export type { HistoryItem };

export type ActiveView = "translator" | "settings";

// Shared idempotent init promise so cold-start incoming text waits for real config
let initPromise: Promise<void> | null = null;

// rAF delta coalescing buffer to reduce React re-renders during high-speed local LLM streaming
let pendingDeltaReqId: string | null = null;
let pendingDeltaText = "";
let pendingDeltaRafId: number | null = null;

// Perf mark for translate -> first streamed chunk (duration only).
let firstChunkMark: { requestId: string; startedAtMs: number } | null = null;

function clearPendingDelta() {
  if (pendingDeltaRafId !== null && typeof cancelAnimationFrame !== "undefined") {
    cancelAnimationFrame(pendingDeltaRafId);
  }
  pendingDeltaRafId = null;
  pendingDeltaReqId = null;
  pendingDeltaText = "";
}

interface AppState {
  config: AppConfig;
  configLoaded: boolean;
  activeView: ActiveView;
  settingsTab: SettingsTab;
  historyOpen: boolean;
  pinned: boolean;
  sourceText: string;
  translatedText: string;
  effectiveTargetLang: string | null;
  autoFlippedLabel: string | null;
  isTranslating: boolean;
  errorMessage: string | null;
  ocrNotice: string | null;
  activeRequestId: string | null;
  activeRequestSourceText: string | null;
  activeRequestKind: HistoryKind | null;
  activeRequestSourceLang: string | null;
  activeRequestProviderId: string | null;
  /** True when the shown result came from the history cache, no request sent. */
  resultFromCache: boolean;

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
  setActiveView: (view: ActiveView, tab?: SettingsTab) => void;
  setSettingsTab: (tab: SettingsTab) => void;
  setHistoryOpen: (open: boolean) => void;
  togglePinned: () => Promise<void>;
  setSourceText: (text: string) => void;
  setSourceLang: (lang: string) => Promise<void>;
  setTargetLang: (lang: string) => Promise<void>;
  swapLanguages: () => Promise<void>;
  setActiveProvider: (providerId: string, autoTranslate?: boolean) => Promise<void>;
  updateConfig: (partial: Partial<AppConfig>) => Promise<void>;
  upsertProvider: (provider: ProviderConfig) => Promise<void>;
  removeProvider: (providerId: string) => Promise<void>;
  translate: (
    overrideText?: string,
    fromIncoming?: boolean,
    options?: { bypassCache?: boolean }
  ) => Promise<void>;
  runQuickAction: (text: string, action: QuickAction) => Promise<void>;
  refineTranslation: (instruction: string) => Promise<void>;
  stopTranslation: () => Promise<void>;
  handleChunkEvent: (event: TranslateChunkEvent) => void;
  setErrorMessage: (message: string | null) => void;
  applyExtractedText: (text: string, copied: boolean, copyError: string | null) => void;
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

export const useAppStore = create<AppState>((set, get) => {
  const syncAutoHideSuspended = () => {
    const st = get();
    const keepVisible =
      st.activeView === "settings" ||
      st.localLlmBusy ||
      st.rapidOcrBusy ||
      Boolean(st.updateProgress);
    void setAutoHideSuspended(keepVisible).catch(() => {});
  };

  return {
    config: DEFAULT_CONFIG,
    configLoaded: false,
    activeView: "translator",
    settingsTab: "offline",
    historyOpen: false,
    pinned: false,
    sourceText: "",
    translatedText: "",
    effectiveTargetLang: null,
    autoFlippedLabel: null,
    isTranslating: false,
    errorMessage: null,
    ocrNotice: null,
    activeRequestId: null,
    activeRequestSourceText: null,
    activeRequestKind: null,
    activeRequestSourceLang: null,
    activeRequestProviderId: null,
    resultFromCache: false,

    history: initialHistory,
    // Sentinel `history.length` means "not viewing a past entry yet", so Prev lands on the newest entry
    historyIndex: initialHistory.length,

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
      if (get().configLoaded) return;
      if (initPromise) return initPromise;
      initPromise = (async () => {
        try {
          const loaded = await loadConfig();
          set({
            config: {
              ...DEFAULT_CONFIG,
              ...loaded,
              excludedApps: loaded.excludedApps ?? [],
              autoUnwrapLines: loaded.autoUnwrapLines ?? false,
            },
            configLoaded: true,
          });
        } catch {
          set({ configLoaded: true });
        }
        void get().refreshLocalLlmStatus();
        void get().refreshRapidOcrStatus();
        void get().checkForUpdates(true);
      })();
      return initPromise;
    },

    syncConfig: (config) =>
      set({
        config: {
          ...DEFAULT_CONFIG,
          ...config,
          excludedApps: config.excludedApps ?? [],
          autoUnwrapLines: config.autoUnwrapLines ?? false,
        },
        configLoaded: true,
      }),

    setActiveView: (view, tab) => {
      set((s) => ({
        activeView: view,
        settingsTab: tab ?? s.settingsTab,
        historyOpen: view === "settings" ? false : s.historyOpen,
      }));
      syncAutoHideSuspended();
    },

    setSettingsTab: (tab) => set({ settingsTab: tab }),
    setHistoryOpen: (open) => set({ historyOpen: open }),

    togglePinned: async () => {
      const next = !get().pinned;
      set({ pinned: next });
      try {
        await setAlwaysOnTop(next);
      } catch {
        set({ pinned: !next });
      }
    },

    setSourceText: (text) =>
      set({ sourceText: text, errorMessage: null, ocrNotice: null, resultFromCache: false }),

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
        const sanitized: AppConfig = {
          ...next,
          hasOcrRemoteKey: Boolean(
            (next.ocrRemoteKey ?? "").trim() || next.hasOcrRemoteKey
          ),
          ocrRemoteKey: "",
          // Sync PAT / remembered password follow the same rule:
          // keep only the has_* flag in the frontend store.
          hasSyncToken: Boolean(
            (next.syncToken ?? "").trim() || next.hasSyncToken
          ),
          syncToken: "",
          hasSyncPassword: Boolean(
            next.syncRememberPassword &&
              ((next.syncPassword ?? "").trim() || next.hasSyncPassword)
          ),
          syncPassword: "",
        };
        set({ config: sanitized });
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
      const sanitizedProviders = providers.map((p) =>
        p.id === provider.id
          ? {
              ...p,
              hasApiKey: Boolean(p.apiKey.trim() || p.hasApiKey),
              apiKey: "",
            }
          : p
      );
      set({
        config: { ...next, providers: sanitizedProviders },
        errorMessage: null,
      });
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

    translate: async (overrideText, fromIncoming = false, options) => {
      if (!get().configLoaded) {
        await get().init();
      }

      let rawSource = overrideText ?? get().sourceText;
      if (fromIncoming && get().config.autoUnwrapLines) {
        rawSource = unwrapOcrLines(rawSource);
      }
      const text = rawSource.trim();
      if (!text) return;
      const translateStartedAtMs = nowMs();

      clearPendingDelta();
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

      // Translation cache: identical source + language pair + provider
      // replays the newest history entry instead of sending a request.
      // "重新翻译" passes bypassCache to force a fresh result.
      if (!options?.bypassCache) {
        const hit = findCachedTranslation(get().history, {
          sourceText: text,
          sourceLang,
          targetLang: resolvedTarget,
          providerId: activeProviderId,
        });
        if (hit) {
          const prevReq = get().activeRequestId;
          if (prevReq) {
            void cancelTranslation(prevReq).catch(() => {});
          }
          firstChunkMark = null;
          set({
            sourceText: rawSource,
            translatedText: hit.item.translatedText,
            effectiveTargetLang: resolvedTarget,
            autoFlippedLabel,
            isTranslating: false,
            errorMessage: null,
            ocrNotice: null,
            activeRequestId: null,
            activeRequestSourceText: null,
            activeRequestKind: null,
            activeRequestSourceLang: null,
            activeRequestProviderId: null,
            resultFromCache: true,
            historyIndex: hit.index,
          });
          recordPerfSince("cache_hit", translateStartedAtMs);
          return;
        }
      }

      firstChunkMark = { requestId, startedAtMs: translateStartedAtMs };
      set({
        sourceText: rawSource,
        translatedText: "",
        effectiveTargetLang: resolvedTarget,
        autoFlippedLabel,
        isTranslating: true,
        errorMessage: null,
        ocrNotice: null,
        activeRequestId: requestId,
        activeRequestSourceText: rawSource,
        activeRequestKind: "translate",
        activeRequestSourceLang: sourceLang,
        activeRequestProviderId: activeProviderId,
        resultFromCache: false,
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
          activeRequestId: null,
          activeRequestSourceText: null,
          activeRequestKind: null,
          activeRequestSourceLang: null,
          activeRequestProviderId: null,
          errorMessage: formatIpcError(err),
        });
      }
    },

    runQuickAction: async (rawText, action) => {
      if (!get().configLoaded) {
        await get().init();
      }
      let source = rawText;
      if (get().config.autoUnwrapLines) {
        source = unwrapOcrLines(source);
      }
      const text = source.trim();
      if (!text) return;

      clearPendingDelta();
      const requestId = `act_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
      const { targetLang, activeProviderId } = get().config;
      const actionBadge =
        action === "explain"
          ? "解释模式"
          : action === "polish"
            ? "润色模式"
            : action === "summarize"
              ? "总结模式"
              : null;

      set({
        sourceText: source,
        translatedText: "",
        effectiveTargetLang: targetLang,
        autoFlippedLabel: actionBadge,
        isTranslating: true,
        errorMessage: null,
        activeRequestId: requestId,
        activeRequestSourceText: source,
        activeRequestKind: "action",
        activeRequestSourceLang: get().config.sourceLang,
        activeRequestProviderId: activeProviderId,
        resultFromCache: false,
      });

      try {
        await requestQuickAction({
          requestId,
          text,
          action,
          targetLang,
          providerId: activeProviderId,
        });
      } catch (err) {
        if (get().activeRequestId !== requestId) return;
        set({
          isTranslating: false,
          activeRequestId: null,
          activeRequestSourceText: null,
          activeRequestKind: null,
          activeRequestSourceLang: null,
          activeRequestProviderId: null,
          errorMessage: formatIpcError(err),
        });
      }
    },

    refineTranslation: async (instruction) => {
      const trimmedInst = instruction.trim();
      if (!trimmedInst) return;
      if (!get().configLoaded) {
        await get().init();
      }
      const { sourceText, translatedText, effectiveTargetLang, config } = get();
      if (!translatedText.trim()) return;

      clearPendingDelta();
      const requestId = `ref_${Date.now()}_${Math.random().toString(36).slice(2, 7)}`;
      const resolvedTarget = effectiveTargetLang ?? config.targetLang;

      set({
        translatedText: "",
        isTranslating: true,
        errorMessage: null,
        activeRequestId: requestId,
        activeRequestSourceText: sourceText,
        activeRequestKind: "refine",
        activeRequestSourceLang: config.sourceLang,
        activeRequestProviderId: config.activeProviderId,
        resultFromCache: false,
      });

      try {
        await requestRefinement({
          requestId,
          sourceText,
          previousResult: translatedText,
          instruction: trimmedInst,
          targetLang: resolvedTarget,
          providerId: config.activeProviderId,
        });
      } catch (err) {
        if (get().activeRequestId !== requestId) return;
        set({
          translatedText,
          isTranslating: false,
          activeRequestId: null,
          activeRequestSourceText: null,
          activeRequestKind: null,
          activeRequestSourceLang: null,
          activeRequestProviderId: null,
          errorMessage: formatIpcError(err),
        });
      }
    },

    stopTranslation: async () => {
      clearPendingDelta();
      const reqId = get().activeRequestId;
      set({
        isTranslating: false,
        activeRequestId: null,
        activeRequestSourceText: null,
        activeRequestKind: null,
        activeRequestSourceLang: null,
        activeRequestProviderId: null,
      });
      await cancelTranslation(reqId ?? undefined).catch(() => {});
    },

    handleChunkEvent: (event) => {
      if (event.requestId !== get().activeRequestId) return;

      if (event.error) {
        clearPendingDelta();
        if (firstChunkMark?.requestId === event.requestId) {
          firstChunkMark = null;
        }
        set({
          isTranslating: false,
          activeRequestId: null,
          activeRequestSourceText: null,
          activeRequestKind: null,
          activeRequestSourceLang: null,
          activeRequestProviderId: null,
          errorMessage: formatIpcError(event.error),
        });
        return;
      }

      if (event.delta && firstChunkMark?.requestId === event.requestId) {
        recordPerfSince("translate_first_chunk", firstChunkMark.startedAtMs);
        firstChunkMark = null;
      }

      const flushNow = (extraDelta: string, done: boolean) => {
        set((state) => {
          if (state.activeRequestId !== event.requestId) return state;
          let nextTranslated = state.translatedText + extraDelta;
          if (done) {
            // Strip accidental <result>...</result> wrapper tags echoed by some LLMs
            nextTranslated = nextTranslated
              .replace(/^\s*<result>\s*/i, "")
              .replace(/\s*<\/result>\s*$/i, "");
          }
          let nextHistory = state.history;
          let nextIndex = state.historyIndex;

          const snapshotSource = (
            state.activeRequestSourceText ?? state.sourceText
          ).trim();
          if (done && nextTranslated.trim() && snapshotSource) {
            const entry: HistoryItem = {
              sourceText: state.activeRequestSourceText ?? state.sourceText,
              translatedText: nextTranslated,
              targetLang: state.effectiveTargetLang ?? state.config.targetLang,
              sourceLang:
                state.activeRequestSourceLang ?? state.config.sourceLang,
              providerId:
                state.activeRequestProviderId ?? state.config.activeProviderId,
              kind: state.activeRequestKind ?? "translate",
            };
            nextHistory = upsertHistoryEntry(state.history, entry);
            nextIndex = nextHistory.length - 1;
            persistHistory(nextHistory);
          }

          return {
            translatedText: nextTranslated,
            isTranslating: !done,
            activeRequestId: done ? null : state.activeRequestId,
            activeRequestSourceText: done ? null : state.activeRequestSourceText,
            activeRequestKind: done ? null : state.activeRequestKind,
            activeRequestSourceLang: done ? null : state.activeRequestSourceLang,
            activeRequestProviderId: done ? null : state.activeRequestProviderId,
            history: nextHistory,
            historyIndex: nextIndex,
          };
        });
      };

      if (event.done) {
        const buffered =
          pendingDeltaReqId === event.requestId ? pendingDeltaText : "";
        clearPendingDelta();
        flushNow(buffered + event.delta, true);
        return;
      }

      if (typeof requestAnimationFrame === "undefined") {
        flushNow(event.delta, false);
        return;
      }

      if (pendingDeltaReqId !== event.requestId) {
        clearPendingDelta();
        pendingDeltaReqId = event.requestId;
      }
      pendingDeltaText += event.delta;
      if (pendingDeltaRafId === null) {
        const reqId = event.requestId;
        pendingDeltaRafId = requestAnimationFrame(() => {
          const textToFlush = pendingDeltaReqId === reqId ? pendingDeltaText : "";
          pendingDeltaRafId = null;
          pendingDeltaText = "";
          if (textToFlush) {
            flushNow(textToFlush, false);
          }
        });
      }
    },

    setErrorMessage: (message) => {
      if (message === null) {
        set({ errorMessage: null });
        return;
      }
      clearPendingDelta();
      const prevReq = get().activeRequestId;
      if (prevReq) {
        void cancelTranslation(prevReq).catch(() => {});
      }
      set({
        errorMessage: message,
        ocrNotice: null,
        isTranslating: false,
        activeRequestId: null,
        activeRequestSourceText: null,
        activeRequestKind: null,
        activeRequestSourceLang: null,
        activeRequestProviderId: null,
      });
      get().setActiveView("translator");
    },

    applyExtractedText: (text, copied, copyError) => {
      clearPendingDelta();
      const prevReq = get().activeRequestId;
      if (prevReq) {
        void cancelTranslation(prevReq).catch(() => {});
      }
      const charCount = Array.from(text).length;
      set({
        sourceText: text,
        translatedText: "",
        autoFlippedLabel: null,
        resultFromCache: false,
        errorMessage: copied ? null : copyError ?? "写入剪贴板失败，请点击下方「原文」手动复制",
        ocrNotice: copied ? `已提取 ${charCount} 字并复制到剪贴板` : null,
        isTranslating: false,
        activeRequestId: null,
        activeRequestSourceText: null,
        activeRequestKind: null,
        activeRequestSourceLang: null,
        activeRequestProviderId: null,
      });
      get().setActiveView("translator");
    },

    clear: () => {
      clearPendingDelta();
      const reqId = get().activeRequestId;
      void cancelTranslation(reqId ?? undefined).catch(() => {});
      set((state) => ({
        sourceText: "",
        translatedText: "",
        autoFlippedLabel: null,
        resultFromCache: false,
        errorMessage: null,
        ocrNotice: null,
        isTranslating: false,
        activeRequestId: null,
        activeRequestSourceText: null,
        activeRequestKind: null,
        activeRequestSourceLang: null,
        activeRequestProviderId: null,
        historyIndex: state.history.length,
      }));
    },

    navigateHistory: (delta) => {
      const { history, historyIndex } = get();
      if (!history.length) return;
      const nextIdx = Math.max(
        0,
        Math.min(history.length - 1, historyIndex + delta)
      );
      get().selectHistoryItem(nextIdx);
    },

    selectHistoryItem: (index) => {
      const { history, activeRequestId } = get();
      const item = history[index];
      if (!item) return;
      clearPendingDelta();
      if (activeRequestId) {
        void cancelTranslation(activeRequestId).catch(() => {});
      }
      set({
        historyIndex: index,
        sourceText: item.sourceText,
        translatedText: item.translatedText,
        autoFlippedLabel: null,
        resultFromCache: false,
        activeRequestId: null,
        activeRequestSourceText: null,
        activeRequestKind: null,
        activeRequestSourceLang: null,
        activeRequestProviderId: null,
        errorMessage: null,
        isTranslating: false,
      });
    },

    clearHistory: () => {
      persistHistory([]);
      set({ history: [], historyIndex: 0 });
    },

    checkForUpdates: async (silent = false) => {
      if (get().checkingUpdate) return;
      set({
        checkingUpdate: true,
        updateError: silent ? get().updateError : null,
      });
      try {
        const info = await checkUpdate();
        set({ updateInfo: info, checkingUpdate: false });
      } catch (err) {
        set({
          checkingUpdate: false,
          updateError: silent
            ? null
            : formatIpcError(err),
        });
      }
    },

    installUpdate: async () => {
      const info = get().updateInfo;
      if (!info?.downloadUrl || !info.assetName || get().updateProgress) return;
      set({
        updateError: null,
        updateProgress: {
          downloaded: 0,
          total: 0,
          percent: 0,
          status: "downloading",
        },
      });
      syncAutoHideSuspended();
      try {
        await downloadAndInstallUpdate(info.downloadUrl, info.assetName);
      } catch (err) {
        set({
          updateProgress: null,
          updateError: formatIpcError(err),
        });
      } finally {
        syncAutoHideSuspended();
      }
    },

    setUpdateProgress: (progress) => {
      if (progress?.status === "error") {
        set({ updateProgress: null });
        syncAutoHideSuspended();
        return;
      }
      set({ updateProgress: progress });
    },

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
      syncAutoHideSuspended();
      try {
        const st = await installLocalHunyuan(mirror);
        set({ localLlmStatus: st, localLlmProgress: null, localLlmBusy: false });
        await get().setActiveProvider("hunyuan-local", false);
      } catch (err) {
        set({
          localLlmBusy: false,
          localLlmProgress: null,
          localLlmError: formatIpcError(err),
        });
      } finally {
        syncAutoHideSuspended();
      }
    },

    startHunyuan: async () => {
      if (get().localLlmBusy) return;
      set({ localLlmBusy: true, localLlmError: null });
      syncAutoHideSuspended();
      try {
        const st = await startLocalHunyuan();
        set({ localLlmStatus: st, localLlmBusy: false });
      } catch (err) {
        set({
          localLlmBusy: false,
          localLlmError: formatIpcError(err),
        });
      } finally {
        syncAutoHideSuspended();
      }
    },

    stopHunyuan: async () => {
      if (get().localLlmBusy) return;
      set({ localLlmBusy: true, localLlmError: null });
      syncAutoHideSuspended();
      try {
        const st = await stopLocalHunyuan();
        set({ localLlmStatus: st, localLlmBusy: false });
      } catch (err) {
        set({
          localLlmBusy: false,
          localLlmError: formatIpcError(err),
        });
      } finally {
        syncAutoHideSuspended();
      }
    },

    deleteHunyuan: async () => {
      if (get().localLlmBusy) return;
      set({ localLlmBusy: true, localLlmError: null });
      syncAutoHideSuspended();
      try {
        const st = await deleteLocalHunyuanModel();
        set({ localLlmStatus: st, localLlmBusy: false });
      } catch (err) {
        set({
          localLlmBusy: false,
          localLlmError: formatIpcError(err),
        });
      } finally {
        syncAutoHideSuspended();
      }
    },

    setLocalLlmProgress: (progress) => {
      if (!get().localLlmBusy || progress?.stage === "done") {
        set({ localLlmProgress: null });
        return;
      }
      set({ localLlmProgress: progress });
    },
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
      syncAutoHideSuspended();
      try {
        const st = await installRapidOcr(mirror);
        set({ rapidOcrStatus: st, rapidOcrProgress: null, rapidOcrBusy: false });
        await get().updateConfig({ ocrEngine: "rapid_ocr" });
      } catch (err) {
        set({
          rapidOcrBusy: false,
          rapidOcrProgress: null,
          rapidOcrError: formatIpcError(err),
        });
      } finally {
        syncAutoHideSuspended();
      }
    },

    stopRapidOcrEngine: async () => {
      if (get().rapidOcrBusy) return;
      set({ rapidOcrBusy: true, rapidOcrError: null });
      syncAutoHideSuspended();
      try {
        const st = await stopRapidOcr();
        set({ rapidOcrStatus: st, rapidOcrBusy: false });
      } catch (err) {
        set({
          rapidOcrBusy: false,
          rapidOcrError: formatIpcError(err),
        });
      } finally {
        syncAutoHideSuspended();
      }
    },

    deleteRapidOcrEngine: async () => {
      if (get().rapidOcrBusy) return;
      set({ rapidOcrBusy: true, rapidOcrError: null });
      syncAutoHideSuspended();
      try {
        const st = await deleteRapidOcr();
        set({ rapidOcrStatus: st, rapidOcrBusy: false });
      } catch (err) {
        set({
          rapidOcrBusy: false,
          rapidOcrError: formatIpcError(err),
        });
      } finally {
        syncAutoHideSuspended();
      }
    },

    setRapidOcrProgress: (progress) => {
      if (!get().rapidOcrBusy || progress?.stage === "done") {
        set({ rapidOcrProgress: null });
        return;
      }
      set({ rapidOcrProgress: progress });
    },
    setRapidOcrStatus: (status) => set({ rapidOcrStatus: status }),
  };
});
