import { useState } from "react";
import {
  ArrowRight,
  Camera,
  Check,
  Copy,
  Eraser,
  Loader2,
  Pin,
  PinOff,
  Settings,
  Sparkles,
  X,
} from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import { LANGUAGES } from "../types/translator";
import {
  hideCurrentWindow,
  startScreenshotCapture,
} from "../services/tauri";

export function TranslatorCard() {
  const {
    config,
    pinned,
    sourceText,
    translatedText,
    isTranslating,
    errorMessage,
    updateInfo,
    togglePinned,
    setActiveView,
    setSourceText,
    setSourceLang,
    setTargetLang,
    setActiveProvider,
    translate,
    clear,
  } = useAppStore();

  const [copied, setCopied] = useState(false);

  const handleCopy = async () => {
    if (!translatedText) return;
    await navigator.clipboard.writeText(translatedText);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1500);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
      e.preventDefault();
      void translate();
    }
  };

  return (
    <div className="flex h-full flex-col overflow-hidden rounded-2xl border border-slate-200/80 bg-white/95 shadow-2xl backdrop-blur-xl dark:border-slate-700/70 dark:bg-slate-900/95">
      {/* Draggable Title Bar */}
      <header
        data-tauri-drag-region
        className="flex items-center justify-between border-b border-slate-200/70 px-3.5 py-2.5 select-none dark:border-slate-800"
      >
        <div className="flex items-center gap-2 pointer-events-none">
          <img
            src="/icon.png"
            alt="SnapTrans"
            className="h-5 w-5 rounded-md shadow-xs"
          />
          <span className="text-sm font-semibold tracking-tight text-slate-800 dark:text-slate-100">
            SnapTrans · 秒译
          </span>
        </div>

        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => void startScreenshotCapture()}
            title={`截图 OCR 翻译 (${config.shortcuts.screenshot})`}
            className="rounded-lg p-1.5 text-slate-500 transition hover:bg-sky-50 hover:text-sky-600 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-sky-400"
          >
            <Camera className="h-4 w-4" />
          </button>

          <button
            type="button"
            onClick={() => void togglePinned()}
            title={pinned ? "取消置顶" : "置顶窗口"}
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
            title={
              updateInfo?.hasUpdate
                ? `发现新版本 v${updateInfo.latestVersion}，点击查看`
                : "引擎与快捷键设置"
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
            title="隐藏窗口 (Esc)"
            className="rounded-lg p-1.5 text-slate-400 transition hover:bg-rose-50 hover:text-rose-500 dark:hover:bg-rose-500/15 dark:hover:text-rose-400"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      </header>

      {/* Toolbar: Language & Provider Selection */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-100 bg-slate-50/70 px-3.5 py-2 dark:border-slate-800/80 dark:bg-slate-900/60">
        <div className="flex items-center gap-1.5">
          <select
            value={config.sourceLang}
            onChange={(e) => void setSourceLang(e.target.value)}
            className="rounded-lg border border-slate-200 bg-white px-2 py-1 text-xs font-medium text-slate-700 outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
          >
            {LANGUAGES.map((lang) => (
              <option key={lang.code} value={lang.code}>
                {lang.label}
              </option>
            ))}
          </select>

          <ArrowRight className="h-3.5 w-3.5 text-slate-400" />

          <select
            value={config.targetLang}
            onChange={(e) => void setTargetLang(e.target.value)}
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
          value={config.activeProviderId}
          onChange={(e) => void setActiveProvider(e.target.value)}
          className="max-w-[165px] truncate rounded-lg border border-slate-200 bg-white px-2 py-1 text-xs font-medium text-slate-700 outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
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

      {/* Main Content */}
      <main className="flex flex-1 flex-col gap-2.5 overflow-y-auto p-3.5">
        {/* Source Text Area */}
        <section className="flex flex-col rounded-xl border border-slate-200/80 bg-slate-50/60 p-2.5 focus-within:border-sky-400/80 focus-within:bg-white dark:border-slate-800 dark:bg-slate-800/40 dark:focus-within:bg-slate-800/80">
          <textarea
            value={sourceText}
            onChange={(e) => setSourceText(e.target.value)}
            onKeyDown={handleKeyDown}
            rows={4}
            placeholder="输入或粘贴文本，或按 Alt+Q 截图 OCR / Alt+D 划词翻译..."
            className="w-full resize-none bg-transparent text-sm leading-relaxed text-slate-800 placeholder:text-slate-400 focus:outline-none dark:text-slate-100 dark:placeholder:text-slate-500"
          />
          <div className="mt-1.5 flex items-center justify-between">
            <span className="text-[11px] text-slate-400">
              Ctrl + Enter 立即翻译
            </span>
            <div className="flex items-center gap-1.5">
              {sourceText && (
                <button
                  type="button"
                  onClick={clear}
                  className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-slate-500 transition hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-700"
                >
                  <Eraser className="h-3.5 w-3.5" />
                  清空
                </button>
              )}
              <button
                type="button"
                disabled={!sourceText.trim() || isTranslating}
                onClick={() => void translate()}
                className="inline-flex items-center gap-1.5 rounded-lg bg-gradient-to-r from-sky-500 to-teal-500 px-3 py-1 text-xs font-medium text-white shadow-xs transition hover:opacity-95 disabled:cursor-not-allowed disabled:opacity-45"
              >
                {isTranslating ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Sparkles className="h-3.5 w-3.5" />
                )}
                {isTranslating ? "翻译中..." : "秒译"}
              </button>
            </div>
          </div>
        </section>

        {/* Translated Result Area */}
        <section className="flex flex-1 flex-col rounded-xl border border-sky-200/70 bg-gradient-to-b from-sky-50/50 to-white p-3 dark:border-sky-900/60 dark:from-sky-950/30 dark:to-slate-900/40">
          <div className="mb-1.5 flex items-center justify-between">
            <span className="text-xs font-semibold text-sky-700 dark:text-sky-400">
              译文
            </span>
            <button
              type="button"
              disabled={!translatedText}
              onClick={() => void handleCopy()}
              className="inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-xs text-slate-500 transition hover:bg-sky-100/70 hover:text-sky-700 disabled:opacity-40 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-sky-300"
            >
              {copied ? (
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

          {errorMessage ? (
            <div className="rounded-lg border border-rose-200 bg-rose-50 px-3 py-2 text-xs text-rose-600 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300">
              {errorMessage}
            </div>
          ) : translatedText ? (
            <div className="flex-1 whitespace-pre-wrap text-sm leading-relaxed text-slate-800 dark:text-slate-100">
              {translatedText}
              {isTranslating && (
                <span className="ml-0.5 inline-block h-4 w-1.5 animate-pulse rounded-xs bg-sky-500 align-middle" />
              )}
            </div>
          ) : (
            <div className="flex flex-1 items-center justify-center text-xs text-slate-400 dark:text-slate-500">
              译文将在此处流式显示
            </div>
          )}
        </section>
      </main>
    </div>
  );
}
