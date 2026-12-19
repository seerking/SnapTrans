import { useEffect, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import {
  ArrowLeftRight,
  Camera,
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  CornerDownLeft,
  Cpu,
  Eraser,
  History,
  ImagePlus,
  Loader2,
  Pin,
  PinOff,
  RotateCcw,
  Search,
  SendHorizontal,
  Settings,
  Sparkles,
  Square,
  Trash2,
  Volume2,
  VolumeX,
  WrapText,
  X,
} from "lucide-react";

import { useAppStore } from "../store/useAppStore";
import { LANGUAGES } from "../types/translator";
import {
  hideCurrentWindow,
  ocrImageBase64,
  pasteTextToActiveWindow,
  setAutoHideSuspended,
  startScreenshotCapture,
  writeClipboardText,
} from "../services/tauri";
import { isLocalProviderUrl, unwrapOcrLines, formatIpcError } from "../utils/format";
import { REFINE_PRESETS, guessSpeechLang, imageBlobToPngBase64 } from "./translator/helpers";
import { nowMs, recordPerfSince } from "../utils/perf";

export function TranslatorCard() {
  const {
    config,
    pinned,
    sourceText,
    translatedText,
    effectiveTargetLang,
    autoFlippedLabel,
    resultFromCache,
    isTranslating,
    errorMessage,
    ocrNotice,
    history,
    historyIndex,
    historyOpen,
    updateInfo,
    localLlmStatus,
    togglePinned,
    setActiveView,
    setHistoryOpen,
    setSourceText,
    setSourceLang,
    setTargetLang,
    swapLanguages,
    setActiveProvider,
    translate,
    refineTranslation,
    stopTranslation,
    setErrorMessage,
    clear,
    navigateHistory,
    selectHistoryItem,
    clearHistory,
  } = useAppStore(
    useShallow((s) => ({
      config: s.config,
      pinned: s.pinned,
      sourceText: s.sourceText,
      translatedText: s.translatedText,
      effectiveTargetLang: s.effectiveTargetLang,
      autoFlippedLabel: s.autoFlippedLabel,
      resultFromCache: s.resultFromCache,
      isTranslating: s.isTranslating,
      errorMessage: s.errorMessage,
      ocrNotice: s.ocrNotice,
      history: s.history,
      historyIndex: s.historyIndex,
      historyOpen: s.historyOpen,
      updateInfo: s.updateInfo,
      localLlmStatus: s.localLlmStatus,
      togglePinned: s.togglePinned,
      setActiveView: s.setActiveView,
      setHistoryOpen: s.setHistoryOpen,
      setSourceText: s.setSourceText,
      setSourceLang: s.setSourceLang,
      setTargetLang: s.setTargetLang,
      swapLanguages: s.swapLanguages,
      setActiveProvider: s.setActiveProvider,
      translate: s.translate,
      refineTranslation: s.refineTranslation,
      stopTranslation: s.stopTranslation,
      setErrorMessage: s.setErrorMessage,
      clear: s.clear,
      navigateHistory: s.navigateHistory,
      selectHistoryItem: s.selectHistoryItem,
      clearHistory: s.clearHistory,
    }))
  );

  const [copiedTarget, setCopiedTarget] = useState(false);
  const [copiedSource, setCopiedSource] = useState(false);
  const [speakingSide, setSpeakingSide] = useState<"source" | "target" | null>(
    null
  );
  const [historyQuery, setHistoryQuery] = useState("");
  const [refineInput, setRefineInput] = useState("");
  const [isExtractingImage, setIsExtractingImage] = useState(false);
  const [isDraggingImage, setIsDraggingImage] = useState(false);

  const activeUtterRef = useRef<SpeechSynthesisUtterance | null>(null);
  const copiedTargetTimerRef = useRef<number | null>(null);
  const copiedSourceTimerRef = useRef<number | null>(null);
  const imageInputRef = useRef<HTMLInputElement | null>(null);
  const dragDepthRef = useRef(0);
  const fileDialogOpenRef = useRef(false);

  const handleExtractImage = async (blob: Blob) => {
    setErrorMessage(null);
    setIsExtractingImage(true);
    const ocrStartedAtMs = nowMs();
    try {
      const pngBase64 = await imageBlobToPngBase64(blob);
      const extracted = await ocrImageBase64(pngBase64);
      recordPerfSince("ocr_image_extract", ocrStartedAtMs);
      const trimmed = extracted.trim();
      if (!trimmed) {
        setErrorMessage("未在图片中识别到文字");
        return;
      }
      setSourceText(trimmed);
      void translate(trimmed, true);
    } catch (err) {
      setErrorMessage(formatIpcError(err));
    } finally {
      setIsExtractingImage(false);
    }
  };

  const handleExtractImageRef = useRef(handleExtractImage);
  handleExtractImageRef.current = handleExtractImage;

  const stopSpeech = () => {
    activeUtterRef.current = null;
    if (typeof window !== "undefined" && "speechSynthesis" in window) {
      window.speechSynthesis.cancel();
    }
    setSpeakingSide(null);
  };

  useEffect(() => {
    const onVisibility = () => {
      if (document.hidden) stopSpeech();
    };
    const onWindowFocus = () => {
      if (fileDialogOpenRef.current) {
        fileDialogOpenRef.current = false;
        void setAutoHideSuspended(false);
      }
    };
    const onPasteGlobal = (e: ClipboardEvent) => {
      const items = e.clipboardData?.items;
      if (!items) return;
      for (const item of Array.from(items)) {
        if (item.type.startsWith("image/")) {
          const blob = item.getAsFile();
          if (blob) {
            e.preventDefault();
            void handleExtractImageRef.current(blob);
            return;
          }
        }
      }
    };
    const copyTranslated = () => {
      const translated = useAppStore.getState().translatedText;
      if (!translated) return false;
      void writeClipboardText(translated)
        .then(() => {
          setCopiedTarget(true);
          if (copiedTargetTimerRef.current) {
            window.clearTimeout(copiedTargetTimerRef.current);
          }
          copiedTargetTimerRef.current = window.setTimeout(
            () => setCopiedTarget(false),
            1500
          );
        })
        .catch(() => {});
      return true;
    };
    const onKeyDownGlobal = (e: KeyboardEvent) => {
      // Ctrl+Shift+C: always copy the translation.
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.code === "KeyC") {
        if (copyTranslated()) e.preventDefault();
        return;
      }
      // Ctrl+C with no text selection: copy the translation instead of
      // doing nothing. A real selection (page or input/textarea) is left
      // to the browser's native copy.
      if (
        (e.ctrlKey || e.metaKey) &&
        !e.shiftKey &&
        !e.altKey &&
        e.code === "KeyC"
      ) {
        const selection = window.getSelection();
        if (selection && !selection.isCollapsed && selection.toString()) {
          return;
        }
        const active = document.activeElement;
        if (
          (active instanceof HTMLInputElement ||
            active instanceof HTMLTextAreaElement) &&
          active.selectionStart !== null &&
          active.selectionEnd !== null &&
          active.selectionStart !== active.selectionEnd
        ) {
          return;
        }
        if (copyTranslated()) e.preventDefault();
        return;
      }
      // Enter (focus outside inputs/buttons): copy the translation.
      if (
        e.key === "Enter" &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        !e.shiftKey &&
        !e.isComposing
      ) {
        const active = document.activeElement;
        if (
          active instanceof HTMLInputElement ||
          active instanceof HTMLTextAreaElement ||
          active instanceof HTMLSelectElement ||
          active instanceof HTMLButtonElement ||
          (active instanceof HTMLElement && active.isContentEditable)
        ) {
          return;
        }
        if (copyTranslated()) e.preventDefault();
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    window.addEventListener("focus", onWindowFocus);
    window.addEventListener("paste", onPasteGlobal);
    window.addEventListener("keydown", onKeyDownGlobal);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      window.removeEventListener("focus", onWindowFocus);
      window.removeEventListener("paste", onPasteGlobal);
      window.removeEventListener("keydown", onKeyDownGlobal);
      if (fileDialogOpenRef.current) {
        fileDialogOpenRef.current = false;
        void setAutoHideSuspended(false);
      }
      stopSpeech();
      if (copiedTargetTimerRef.current) {
        window.clearTimeout(copiedTargetTimerRef.current);
      }
      if (copiedSourceTimerRef.current) {
        window.clearTimeout(copiedSourceTimerRef.current);
      }
    };
  }, []);

  const filteredHistory = useMemo(() => {
    const q = historyQuery.trim().toLowerCase();
    return history
      .map((item, idx) => ({ item, idx }))
      .reverse()
      .filter(
        ({ item }) =>
          !q ||
          item.sourceText.toLowerCase().includes(q) ||
          item.translatedText.toLowerCase().includes(q)
      );
  }, [history, historyQuery]);

  const activeProvider = config.providers.find(
    (p) => p.id === config.activeProviderId
  );
  const needsHunyuanInstall =
    activeProvider?.kind === "local_hunyuan" &&
    localLlmStatus !== null &&
    !(localLlmStatus.runtimeInstalled && localLlmStatus.modelInstalled);
  const needsApiKey =
    Boolean(activeProvider) &&
    activeProvider?.kind !== "local_hunyuan" &&
    !activeProvider?.apiKey.trim() &&
    !activeProvider?.hasApiKey &&
    !isLocalProviderUrl(activeProvider?.baseUrl ?? "");

  const showSpeak = config.showSpeak !== false;

  useEffect(() => {
    if (!showSpeak) stopSpeech();
    // stopSpeech is stable enough for this toggle; re-run only on toggle.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [showSpeak]);

  const visibleRefinePresets = REFINE_PRESETS.filter((preset) => {
    if (preset.feature === "polish") return config.showPolish !== false;
    if (preset.feature === "summarize") return config.showSummarize !== false;
    return config.showExplain !== false;
  });

  const handleSpeak = (
    side: "source" | "target",
    text: string,
    langHint?: string | null
  ) => {
    if (typeof window === "undefined" || !("speechSynthesis" in window)) return;
    if (speakingSide === side) {
      stopSpeech();
      return;
    }
    const trimmed = text.trim();
    if (!trimmed) return;
    window.speechSynthesis.cancel();
    const utter = new SpeechSynthesisUtterance(trimmed);
    activeUtterRef.current = utter;
    utter.lang = guessSpeechLang(trimmed, langHint);
    utter.onend = () => {
      if (activeUtterRef.current === utter) {
        activeUtterRef.current = null;
        setSpeakingSide(null);
      }
    };
    utter.onerror = () => {
      if (activeUtterRef.current === utter) {
        activeUtterRef.current = null;
        setSpeakingSide(null);
      }
    };
    setSpeakingSide(side);
    window.speechSynthesis.speak(utter);
  };

  const handleCopyTarget = async () => {
    if (!translatedText) return;
    try {
      await writeClipboardText(translatedText);
      setCopiedTarget(true);
      if (copiedTargetTimerRef.current) {
        window.clearTimeout(copiedTargetTimerRef.current);
      }
      copiedTargetTimerRef.current = window.setTimeout(
        () => setCopiedTarget(false),
        1500
      );
    } catch (err) {
      setErrorMessage(formatIpcError(err));
    }
  };

  const handlePasteBack = async () => {
    if (!translatedText) return;
    try {
      await pasteTextToActiveWindow(translatedText);
    } catch (err) {
      setErrorMessage(formatIpcError(err));
    }
  };

  const handleCopySource = async () => {
    if (!sourceText) return;
    try {
      await writeClipboardText(sourceText);
      setCopiedSource(true);
      if (copiedSourceTimerRef.current) {
        window.clearTimeout(copiedSourceTimerRef.current);
      }
      copiedSourceTimerRef.current = window.setTimeout(
        () => setCopiedSource(false),
        1500
      );
    } catch (err) {
      setErrorMessage(formatIpcError(err));
    }
  };

  const handleMergeLines = () => {
    if (!sourceText.trim()) return;
    const merged = unwrapOcrLines(sourceText);
    setSourceText(merged);
    void translate(merged);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
      e.preventDefault();
      void translate();
    }
  };

  const safeRun = (promise: Promise<unknown>) => {
    void promise.catch((err) => {
      setErrorMessage(formatIpcError(err));
    });
  };

  const openImagePicker = () => {
    fileDialogOpenRef.current = true;
    void setAutoHideSuspended(true);
    imageInputRef.current?.click();
  };

  const handleImageFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    fileDialogOpenRef.current = false;
    void setAutoHideSuspended(false);
    const file = e.target.files?.[0];
    e.target.value = "";
    if (file) {
      void handleExtractImage(file);
    }
  };

  const handleDragEnter = (e: React.DragEvent<HTMLDivElement>) => {
    if (Array.from(e.dataTransfer.types).includes("Files")) {
      e.preventDefault();
      dragDepthRef.current += 1;
      setIsDraggingImage(true);
    }
  };

  const handleDragOver = (e: React.DragEvent<HTMLDivElement>) => {
    if (Array.from(e.dataTransfer.types).includes("Files")) {
      e.preventDefault();
      e.dataTransfer.dropEffect = "copy";
    }
  };

  const handleDragLeave = (e: React.DragEvent<HTMLDivElement>) => {
    if (Array.from(e.dataTransfer.types).includes("Files")) {
      e.preventDefault();
      dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
      if (dragDepthRef.current === 0) {
        setIsDraggingImage(false);
      }
    }
  };

  const handleDrop = (e: React.DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    dragDepthRef.current = 0;
    setIsDraggingImage(false);
    const files = Array.from(e.dataTransfer.files);
    const imgFile = files.find((f) => f.type.startsWith("image/"));
    if (imgFile) {
      void handleExtractImage(imgFile);
    } else if (files.length > 0) {
      setErrorMessage("请拖入常见图片文件（PNG / JPG / WebP / BMP）");
    }
  };

  return (
    <div
      onDragEnter={handleDragEnter}
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
      className="relative flex h-full flex-col overflow-hidden rounded-2xl border border-slate-200/90 bg-white shadow-2xl dark:border-slate-700/80 dark:bg-slate-900"
    >
      <input
        ref={imageInputRef}
        type="file"
        accept="image/*"
        onChange={handleImageFileChange}
        className="hidden"
      />
      {isDraggingImage && (
        <div className="pointer-events-none absolute inset-0 z-50 flex flex-col items-center justify-center gap-2 rounded-2xl border-2 border-dashed border-sky-400 bg-sky-50/90 text-sky-700 backdrop-blur-xs dark:border-sky-500 dark:bg-slate-900/90 dark:text-sky-300">
          <ImagePlus className="h-8 w-8" />
          <span className="text-sm font-medium">松手提取图片文字并翻译</span>
        </div>
      )}
      {/* Draggable Title Bar */}
      <header
        data-tauri-drag-region
        className="flex items-center justify-between border-b border-slate-200/70 px-3.5 py-2.5 select-none dark:border-slate-800"
      >
        <div className="pointer-events-none flex items-center gap-2">
          <img
            src="/icon.png"
            alt="SnapTrans"
            className="h-5 w-5 rounded-md shadow-xs"
          />
          <span className="text-sm font-semibold tracking-tight text-slate-800 dark:text-slate-100">
            SnapTrans · 秒译
          </span>
        </div>

        <div className="flex items-center gap-0.5">
          {history.length > 0 && (
            <div className="mr-1 flex items-center rounded-lg border border-slate-200/70 bg-slate-50/80 dark:border-slate-700/70 dark:bg-slate-800/60">
              <button
                type="button"
                disabled={historyIndex <= 0}
                onClick={() => navigateHistory(-1)}
                aria-label="上一条历史"
                title="上一条历史"
                className="p-1 text-slate-500 transition hover:text-slate-800 disabled:opacity-30 dark:text-slate-400 dark:hover:text-slate-100"
              >
                <ChevronLeft className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                disabled={historyIndex >= history.length - 1}
                onClick={() => navigateHistory(1)}
                aria-label="下一条历史"
                title="下一条历史"
                className="p-1 text-slate-500 transition hover:text-slate-800 disabled:opacity-30 dark:text-slate-400 dark:hover:text-slate-100"
              >
                <ChevronRight className="h-3.5 w-3.5" />
              </button>
              <button
                type="button"
                onClick={() => setHistoryOpen(!historyOpen)}
                aria-label="搜索历史记录"
                title={`搜索历史记录 (${history.length})`}
                className={`p-1 transition ${
                  historyOpen
                    ? "text-sky-600 dark:text-sky-400"
                    : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-100"
                }`}
              >
                <History className="h-3.5 w-3.5" />
              </button>
            </div>
          )}

          <button
            type="button"
            disabled={isExtractingImage}
            onClick={openImagePicker}
            aria-label="从图片提取文字"
            title="选择图片提取文字（也支持 Ctrl+V 粘贴或拖入图片）"
            className="rounded-lg p-1.5 text-slate-500 transition hover:bg-sky-50 hover:text-sky-600 disabled:opacity-40 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-sky-400"
          >
            {isExtractingImage ? (
              <Loader2 className="h-4 w-4 animate-spin text-sky-500" />
            ) : (
              <ImagePlus className="h-4 w-4" />
            )}
          </button>

          <button
            type="button"
            onClick={() => safeRun(startScreenshotCapture())}
            aria-label="截图 OCR 翻译"
            title={`截图 OCR 翻译 (${config.shortcuts.screenshot || "未绑定"})`}
            className="rounded-lg p-1.5 text-slate-500 transition hover:bg-sky-50 hover:text-sky-600 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-sky-400"
          >
            <Camera className="h-4 w-4" />
          </button>

          <button
            type="button"
            onClick={() => safeRun(togglePinned())}
            aria-label={pinned ? "取消置顶" : "置顶窗口"}
            title={pinned ? "取消置顶" : "置顶窗口（锁定位置）"}
            className={`rounded-lg p-1.5 transition ${
              pinned
                ? "bg-sky-100 text-sky-600 dark:bg-sky-500/20 dark:text-sky-400"
                : "text-slate-500 hover:bg-slate-100 hover:text-slate-700 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-200"
            }`}
          >
            {pinned ? <Pin className="h-4 w-4" /> : <PinOff className="h-4 w-4" />}
          </button>

          <button
            type="button"
            onClick={() => setActiveView("settings")}
            aria-label="打开设置"
            title={
              updateInfo?.hasUpdate
                ? `发现新版本 v${updateInfo.latestVersion}，点击查看`
                : "引擎、离线模型与快捷键设置"
            }
            className="relative rounded-lg p-1.5 text-slate-500 transition hover:bg-slate-100 hover:text-slate-700 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-200"
          >
            <Settings className="h-4 w-4" />
            {updateInfo?.hasUpdate && (
              <span className="absolute top-1 right-1 h-2 w-2 rounded-full bg-sky-500 ring-2 ring-white dark:ring-slate-900" />
            )}
          </button>

          <button
            type="button"
            onClick={() => void hideCurrentWindow()}
            aria-label="隐藏窗口"
            title="隐藏窗口 (Esc)"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-rose-50 hover:text-rose-500 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </header>

      {/* Toolbar: Language & Provider Selection */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-100 bg-slate-50/70 px-3.5 py-2 dark:border-slate-800/80 dark:bg-slate-900/60">
        <div className="flex items-center gap-1">
          <select
            aria-label="源语言"
            value={config.sourceLang}
            onChange={(e) => safeRun(setSourceLang(e.target.value))}
            className="rounded-lg border border-slate-200 bg-white px-2 py-1 text-xs font-medium text-slate-700 outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
          >
            {LANGUAGES.map((lang) => (
              <option key={lang.code} value={lang.code}>
                {lang.label}
              </option>
            ))}
          </select>

          <button
            type="button"
            onClick={() => safeRun(swapLanguages())}
            aria-label="互换源语言与目标语言"
            title="互换源语言与目标语言"
            className="rounded-md p-1 text-slate-400 transition hover:bg-slate-200/70 hover:text-sky-600 dark:hover:bg-slate-800 dark:hover:text-sky-400"
          >
            <ArrowLeftRight className="h-3.5 w-3.5" />
          </button>

          <select
            aria-label="目标语言"
            value={config.targetLang}
            onChange={(e) => safeRun(setTargetLang(e.target.value))}
            className="rounded-lg border border-slate-200 bg-white px-2 py-1 text-xs font-medium text-slate-700 outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
          >
            {LANGUAGES.filter((l) => l.code !== "auto").map((lang) => (
              <option key={lang.code} value={lang.code}>
                {lang.label}
              </option>
            ))}
          </select>
        </div>

        <select
          aria-label="翻译引擎"
          value={config.activeProviderId}
          onChange={(e) => safeRun(setActiveProvider(e.target.value))}
          className="max-w-[170px] truncate rounded-lg border border-slate-200 bg-white px-2 py-1 text-xs font-medium text-slate-700 outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
        >
          {config.providers
            .filter((p) => p.enabled)
            .map((provider) => (
              <option key={provider.id} value={provider.id}>
                {provider.name}
              </option>
            ))}
        </select>
      </div>

      {/* Collapsible Searchable History Drawer */}
      {historyOpen && history.length > 0 && (
        <div className="border-b border-slate-200/80 bg-slate-50/90 px-3.5 py-2 text-xs dark:border-slate-800 dark:bg-slate-800/50">
          <div className="mb-1.5 flex items-center gap-1.5">
            <div className="relative flex-1">
              <Search className="pointer-events-none absolute top-1/2 left-2 h-3 w-3 -translate-y-1/2 text-slate-400" />
              <input
                value={historyQuery}
                onChange={(e) => setHistoryQuery(e.target.value)}
                aria-label="搜索历史翻译"
                placeholder={`搜索 ${history.length} 条历史翻译...`}
                className="w-full rounded-lg border border-slate-200 bg-white py-1 pr-2 pl-6 text-[11px] outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
              />
            </div>
            <button
              type="button"
              onClick={() => {
                clearHistory();
                setHistoryOpen(false);
                setHistoryQuery("");
              }}
              title="清空全部历史"
              className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-[11px] text-rose-500 transition hover:bg-rose-50 dark:hover:bg-rose-950/40"
            
              aria-label="清空全部历史"
            >
              <Trash2 className="h-3 w-3" />
              清空
            </button>
          </div>
          <div className="max-h-36 space-y-1 overflow-y-auto">
            {filteredHistory.length === 0 ? (
              <p className="py-2 text-center text-[11px] text-slate-400">
                无匹配记录
              </p>
            ) : (
              filteredHistory.map(({ item, idx }) => (
                <button
                  key={`${idx}-${item.sourceText.slice(0, 16)}`}
                  type="button"
                  onClick={() => {
                    selectHistoryItem(idx);
                    setHistoryOpen(false);
                  }}
                  className={`block w-full rounded-lg border px-2 py-1.5 text-left transition ${
                    idx === historyIndex
                      ? "border-sky-300 bg-sky-50/70 dark:border-sky-700 dark:bg-sky-950/40"
                      : "border-transparent bg-white/80 hover:border-slate-200 dark:bg-slate-900/60 dark:hover:border-slate-700"
                  }`}
                
                  aria-label={`历史记录：${item.sourceText}`}
                >
                  <p className="truncate text-[11px] font-medium text-slate-700 dark:text-slate-200">
                    {item.sourceText}
                  </p>
                  <p className="truncate text-[11px] text-slate-500 dark:text-slate-400">
                    {item.translatedText}
                  </p>
                </button>
              ))
            )}
          </div>
        </div>
      )}

      {/* Main Content (fixed source area + independent scrollable result area so toolbar stays sticky) */}
      <main className="flex min-h-0 flex-1 flex-col gap-2.5 overflow-hidden p-3.5">
        {/* Source Text Area */}
        <section className="flex shrink-0 flex-col rounded-xl border border-slate-200/80 bg-slate-50/60 p-2.5 focus-within:border-sky-400/80 focus-within:bg-white dark:border-slate-800 dark:bg-slate-800/40 dark:focus-within:bg-slate-800/80">
          <textarea
            aria-label="原文输入"
            value={sourceText}
            onChange={(e) => setSourceText(e.target.value)}
            onKeyDown={handleKeyDown}
            rows={4}
            placeholder={`输入或粘贴文本/图片、拖入图片文件，或按 ${config.shortcuts.screenshot || "快捷键"} 截图 OCR...`}
            className="max-h-36 w-full resize-none bg-transparent text-sm leading-relaxed text-slate-800 placeholder:text-slate-400 focus:outline-none dark:text-slate-100 dark:placeholder:text-slate-500"
          />
          <div className="mt-1.5 flex items-center justify-between gap-2">
            <div className="flex items-center gap-1">
              {isExtractingImage && (
                <span className="inline-flex items-center gap-1 rounded-md bg-sky-50 px-1.5 py-0.5 text-[11px] font-medium text-sky-600 dark:bg-sky-500/15 dark:text-sky-300">
                  <Loader2 className="h-3 w-3 animate-spin" />
                  正在识别图片文字...
                </span>
              )}
              {!isExtractingImage && sourceText && (
                <>
                  {showSpeak && (
                  <button
                    type="button"
                    onClick={() =>
                      handleSpeak("source", sourceText, config.sourceLang)
                    }
                    title={speakingSide === "source" ? "停止朗读" : "朗读原文"}
                    className={`inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] transition ${
                      speakingSide === "source"
                        ? "bg-sky-100 text-sky-600 dark:bg-sky-500/20 dark:text-sky-300"
                        : "text-slate-500 hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-700"
                    }`}
                  
                    aria-label={speakingSide === "source" ? "停止朗读" : "朗读原文"}
                  >
                    {speakingSide === "source" ? (
                      <VolumeX className="h-3 w-3" />
                    ) : (
                      <Volume2 className="h-3 w-3" />
                    )}
                    朗读
                  </button>
                  )}
                  <button
                    type="button"
                    onClick={handleMergeLines}
                    title="合并多余换行并重译"
                    className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-slate-500 transition hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-700"
                  
                    aria-label="合并多余换行并重译"
                  >
                    <WrapText className="h-3 w-3" />
                    去换行
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleCopySource()}
                    title="复制原文"
                    className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] text-slate-500 transition hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-700"
                  
                    aria-label="复制原文"
                  >
                    {copiedSource ? (
                      <Check className="h-3 w-3 text-emerald-500" />
                    ) : (
                      <Copy className="h-3 w-3" />
                    )}
                    原文
                  </button>
                </>
              )}
              {!isExtractingImage && !sourceText && (
                <span className="text-[11px] text-slate-400">
                  Ctrl + Enter 翻译 · Ctrl + V 粘贴图片提字
                </span>
              )}
            </div>

            <div className="flex items-center gap-1.5">
              {(sourceText || errorMessage) && (
                <button
                  type="button"
                  onClick={clear}
                  className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-slate-500 transition hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-700"
                
                  aria-label="清空原文与译文"
                >
                  <Eraser className="h-3.5 w-3.5" />
                  清空
                </button>
              )}

              {isTranslating ? (
                <button
                  type="button"
                  onClick={() => void stopTranslation()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-rose-500 px-3 py-1 text-xs font-medium text-white shadow-xs transition hover:bg-rose-600"
                
                  aria-label="停止翻译"
                >
                  <Square className="h-3 w-3 fill-current" />
                  停止
                </button>
              ) : (
                <button
                  type="button"
                  disabled={!sourceText.trim()}
                  onClick={() => void translate()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-gradient-to-r from-sky-500 to-teal-500 px-3 py-1 text-xs font-medium text-white shadow-xs transition hover:opacity-95 disabled:cursor-not-allowed disabled:opacity-45"
                
                  aria-label="秒译（开始翻译）"
                >
                  <Sparkles className="h-3.5 w-3.5" />
                  秒译
                </button>
              )}
            </div>
          </div>
        </section>

        {ocrNotice && (
          <div className="flex shrink-0 items-center justify-between gap-2 rounded-xl border border-emerald-200/80 bg-emerald-50/90 px-3 py-1.5 text-xs font-medium text-emerald-700 dark:border-emerald-800/70 dark:bg-emerald-950/40 dark:text-emerald-300">
            <span className="inline-flex items-center gap-1.5">
              <Check className="h-3.5 w-3.5 shrink-0" />
              {ocrNotice}
            </span>
          </div>
        )}

        {/* Translated Result Area */}
        <section className="flex min-h-0 flex-1 flex-col rounded-xl border border-sky-200/70 bg-gradient-to-b from-sky-50/50 to-white p-3 dark:border-sky-900/60 dark:from-sky-950/30 dark:to-slate-900/40">
          <div className="mb-1.5 flex shrink-0 items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <span className="text-xs font-semibold text-sky-700 dark:text-sky-400">
                译文
              </span>
              {autoFlippedLabel && (
                <span className="rounded-full bg-sky-100 px-2 py-0.5 text-[10px] font-medium text-sky-700 dark:bg-sky-500/20 dark:text-sky-300">
                  {autoFlippedLabel}
                </span>
              )}
              {resultFromCache && translatedText && (
                <span
                  title="相同原文、语向与引擎命中本地历史，未发送请求；点「重新翻译」可强制刷新"
                  className="rounded-full bg-emerald-100 px-2 py-0.5 text-[10px] font-medium text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300"
                >
                  缓存
                </span>
              )}
            </div>

            <div className="flex items-center gap-1">
              {translatedText && !isTranslating && (
                <button
                  type="button"
                  onClick={() =>
                    void translate(undefined, false, { bypassCache: true })
                  }
                  aria-label="重新翻译（绕过缓存）"
                  title="重新翻译（绕过缓存，重新请求引擎）"
                  className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-xs text-slate-500 transition hover:bg-sky-100/70 hover:text-sky-700 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-sky-300"
                >
                  <RotateCcw className="h-3.5 w-3.5" />
                  重新翻译
                </button>
              )}
              {showSpeak && (
              <button
                type="button"
                disabled={!translatedText}
                onClick={() =>
                  handleSpeak(
                    "target",
                    translatedText,
                    effectiveTargetLang ?? config.targetLang
                  )
                }
                aria-label={speakingSide === "target" ? "停止朗读" : "朗读译文"}
                title={speakingSide === "target" ? "停止朗读" : "朗读译文"}
                className={`inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-xs transition disabled:opacity-40 ${
                  speakingSide === "target"
                    ? "bg-sky-100 text-sky-700 dark:bg-sky-500/20 dark:text-sky-300"
                    : "text-slate-500 hover:bg-sky-100/70 hover:text-sky-700 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-sky-300"
                }`}
              >
                {speakingSide === "target" ? (
                  <VolumeX className="h-3.5 w-3.5" />
                ) : (
                  <Volume2 className="h-3.5 w-3.5" />
                )}
              </button>
              )}

              <button
                type="button"
                disabled={!translatedText}
                onClick={() => void handlePasteBack()}
                title="隐藏窗口并自动粘贴回原应用 (Ctrl+V)"
                className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs text-slate-500 transition hover:bg-teal-100/70 hover:text-teal-700 disabled:opacity-40 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-teal-300"
              
                aria-label="隐藏窗口并自动粘贴回原应用 (Ctrl+V)"
              >
                <CornerDownLeft className="h-3.5 w-3.5" />
                回填
              </button>

              <button
                type="button"
                disabled={!translatedText}
                onClick={() => void handleCopyTarget()}
                title="复制译文 (Enter / Ctrl+C / Ctrl+Shift+C)"
                className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs text-slate-500 transition hover:bg-sky-100/70 hover:text-sky-700 disabled:opacity-40 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-sky-300"
              
                aria-label="复制译文 (Enter / Ctrl+C / Ctrl+Shift+C)"
              >
                {copiedTarget ? (
                  <>
                    <Check className="h-3.5 w-3.5 text-emerald-500" />
                    已复制
                  </>
                ) : (
                  <>
                    <Copy className="h-3.5 w-3.5" />
                    复制
                  </>
                )}
              </button>
            </div>
          </div>

          <div className="flex min-h-0 flex-1 flex-col overflow-y-auto">
            {errorMessage ? (
              <div className="space-y-2 rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-xs text-rose-600 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300">
                <div className="flex items-start justify-between gap-2">
                  <span className="flex-1 break-words">{errorMessage}</span>
                  <button
                    type="button"
                    onClick={() => setErrorMessage(null)}
                    title="关闭提示"
                    className="shrink-0 rounded p-0.5 text-rose-400 transition hover:bg-rose-100 hover:text-rose-600 dark:hover:bg-rose-900/50"
                  
                    aria-label="关闭提示"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
                <div className="flex items-center gap-1.5">
                  {sourceText.trim() && (
                    <button
                      type="button"
                      onClick={() =>
                        void translate(undefined, false, { bypassCache: true })
                      }
                      className="inline-flex items-center gap-1 rounded-md bg-rose-500/15 px-2 py-0.5 text-[11px] font-medium text-rose-700 transition hover:bg-rose-500/25 dark:text-rose-200"
                    
                      aria-label="重试翻译"
                    >
                      <RotateCcw className="h-3 w-3" />
                      重试
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() =>
                      setActiveView(
                        "settings",
                        needsHunyuanInstall ? "offline" : "providers"
                      )
                    }
                    className="inline-flex items-center gap-1 rounded-md bg-white/80 px-2 py-0.5 text-[11px] font-medium text-slate-700 transition hover:bg-white dark:bg-slate-800 dark:text-slate-200"
                  
                    aria-label="前往配置"
                  >
                    <Settings className="h-3 w-3" />
                    前往配置
                  </button>
                </div>
              </div>
            ) : translatedText ? (
              <div className="flex-1 whitespace-pre-wrap text-sm leading-relaxed text-slate-800 dark:text-slate-100">
                {translatedText}
                {isTranslating && (
                  <span className="ml-0.5 inline-block h-4 w-1.5 animate-pulse rounded-xs bg-sky-500 align-middle" />
                )}
              </div>
            ) : isTranslating ? (
              <div className="flex flex-1 flex-col items-center justify-center gap-2 text-center text-xs text-sky-600 dark:text-sky-400">
                <Loader2 className="h-4 w-4 animate-spin" />
                <span>
                  {activeProvider?.kind === "local_hunyuan" &&
                  !localLlmStatus?.serverRunning
                    ? "正在冷启动混元本地模型，首次加载约 3~8 秒..."
                    : "正在翻译中..."}
                </span>
              </div>
            ) : needsHunyuanInstall || needsApiKey ? (
              <div className="flex flex-1 flex-col items-center justify-center gap-2.5 text-center">
                <p className="text-xs text-slate-500 dark:text-slate-400">
                  {needsHunyuanInstall
                    ? "当前已选「混元离线翻译」，首次使用需下载 1.1 GB 离线模型"
                    : `当前引擎「${activeProvider?.name}」尚未配置 API Key`}
                </p>
                <button
                  type="button"
                  onClick={() =>
                    setActiveView(
                      "settings",
                      needsHunyuanInstall ? "offline" : "providers"
                    )
                  }
                  className="inline-flex items-center gap-1.5 rounded-lg bg-gradient-to-r from-teal-500 to-sky-500 px-3 py-1.5 text-xs font-medium text-white shadow-xs transition hover:opacity-95"
                
                  aria-label={needsHunyuanInstall ? "前往一键下载离线模型" : "前往配置 API Key"}
                >
                  <Cpu className="h-3.5 w-3.5" />
                  {needsHunyuanInstall ? "前往一键下载离线模型" : "前往配置 API Key"}
                </button>
              </div>
            ) : (
              <div className="flex flex-1 items-center justify-center text-xs text-slate-400 dark:text-slate-500">
                译文将在此处流式显示
              </div>
            )}
          </div>

          {translatedText &&
            !isTranslating &&
            !errorMessage &&
            activeProvider?.kind !== "deepl" && (
              <div className="mt-2 shrink-0 space-y-1.5 border-t border-sky-200/60 pt-2 dark:border-sky-900/50">
                {visibleRefinePresets.length > 0 && (
                <div className="flex flex-wrap items-center gap-1">
                  {visibleRefinePresets.map((preset) => (
                    <button
                      key={preset.label}
                      type="button"
                      onClick={() => void refineTranslation(preset.prompt)}
                      className="rounded-md border border-sky-200/80 bg-white/80 px-2 py-0.5 text-[11px] text-slate-600 transition hover:border-sky-400 hover:bg-sky-50 hover:text-sky-700 dark:border-slate-700 dark:bg-slate-800/80 dark:text-slate-300 dark:hover:border-sky-500/70 dark:hover:text-sky-300"
                    
                      aria-label={preset.label}
                    >
                      {preset.label}
                    </button>
                  ))}
                </div>
                )}
                <div className="flex items-center gap-1.5">
                  <input
                    type="text"
                    value={refineInput}
                    onChange={(e) => setRefineInput(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && refineInput.trim()) {
                        e.preventDefault();
                        const inst = refineInput.trim();
                        setRefineInput("");
                        void refineTranslation(inst);
                      }
                    }}
                    aria-label="译后追问或精调指令"
                    placeholder="译后追问或精调（如：改成邮件语气、补充例句）..."
                    className="min-w-0 flex-1 rounded-lg border border-slate-200/90 bg-white/90 px-2.5 py-1 text-[11px] text-slate-700 placeholder-slate-400 outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-900/80 dark:text-slate-200 dark:placeholder-slate-500"
                  />
                  <button
                    type="button"
                    disabled={!refineInput.trim()}
                    onClick={() => {
                      const inst = refineInput.trim();
                      if (!inst) return;
                      setRefineInput("");
                      void refineTranslation(inst);
                    }}
                    title="发送精调指令"
                    className="inline-flex shrink-0 items-center justify-center rounded-lg bg-sky-500 p-1.5 text-white transition hover:bg-sky-600 disabled:cursor-not-allowed disabled:opacity-40"
                  
                    aria-label="发送精调指令"
                  >
                    <SendHorizontal className="h-3 w-3" />
                  </button>
                </div>
              </div>
            )}
        </section>
      </main>
    </div>
  );
}
