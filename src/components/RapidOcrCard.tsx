import { useEffect, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { Download, Loader2, ScanText, Square, Trash2 } from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import type { OcrEngineKind } from "../types/translator";
import { formatMb } from "../utils/format";

export function RapidOcrCard() {
  const {
    ocrEngine,
    status,
    busy,
    progress,
    error,
    updateConfig,
    refreshRapidOcrStatus,
    installRapidOcrEngine,
    stopRapidOcrEngine,
    deleteRapidOcrEngine,
  } = useAppStore(
    useShallow((s) => ({
      ocrEngine: s.config.ocrEngine,
      status: s.rapidOcrStatus,
      busy: s.rapidOcrBusy,
      progress: s.rapidOcrProgress,
      error: s.rapidOcrError,
      updateConfig: s.updateConfig,
      refreshRapidOcrStatus: s.refreshRapidOcrStatus,
      installRapidOcrEngine: s.installRapidOcrEngine,
      stopRapidOcrEngine: s.stopRapidOcrEngine,
      deleteRapidOcrEngine: s.deleteRapidOcrEngine,
    }))
  );

  const [mirror, setMirror] = useState<"github" | "gh_proxy">("gh_proxy");
  const [confirmDelete, setConfirmDelete] = useState(false);

  useEffect(() => {
    void refreshRapidOcrStatus();
  }, [refreshRapidOcrStatus]);

  useEffect(() => {
    if (!confirmDelete) return;
    const timer = window.setTimeout(() => setConfirmDelete(false), 3000);
    return () => window.clearTimeout(timer);
  }, [confirmDelete]);

  const installed = Boolean(status?.installed);
  const activeEngine: OcrEngineKind = ocrEngine ?? "rapid_ocr";

  return (
    <section className="space-y-2.5 rounded-xl border border-indigo-200/80 bg-indigo-50/40 p-3 dark:border-indigo-900/60 dark:bg-indigo-950/20">
      <div className="flex items-start justify-between gap-2">
        <div className="space-y-0.5">
          <div className="flex items-center gap-1.5">
            <ScanText className="h-3.5 w-3.5 text-indigo-600 dark:text-indigo-400" />
            <h2 className="font-semibold text-slate-800 dark:text-slate-100">
              截图 OCR 引擎（RapidOCR 高精度 + 系统兜底）
            </h2>
          </div>
          <p className="text-[11px] text-slate-500 dark:text-slate-400">
            PP-OCR ONNX 离线引擎（约 70 MB），中英混排/暗色代码大幅超越系统自带 OCR；未安装时自动回退 Windows 原生 OCR
          </p>
        </div>

        <span
          className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium ${
            status?.running
              ? "bg-emerald-100 text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300"
              : installed
                ? "bg-indigo-100 text-indigo-700 dark:bg-indigo-500/20 dark:text-indigo-300"
                : "bg-slate-200/80 text-slate-600 dark:bg-slate-800 dark:text-slate-400"
          }`}
        >
          {status?.running ? "运行中" : installed ? "已就绪" : "当前: 系统兜底"}
        </span>
      </div>

      {/* Engine selector */}
      <div className="grid grid-cols-3 gap-1.5">
        {(
          [
            { id: "rapid_ocr", label: "RapidOCR 高精度" },
            { id: "windows_ocr", label: "Windows 原生" },
            { id: "remote_ocr", label: "远程 OCR" },
          ] as const
        ).map((item) => (
          <button
            key={item.id}
            type="button"
            onClick={() => void updateConfig({ ocrEngine: item.id }).catch(() => {})}
            className={`rounded-lg border px-2 py-1 text-[11px] font-medium transition ${
              activeEngine === item.id
                ? "border-indigo-500 bg-indigo-50 text-indigo-700 dark:bg-indigo-500/20 dark:text-indigo-300"
                : "border-slate-200 bg-white text-slate-600 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
            }`}
          
            aria-label={item.label}
          >
            {item.label}
          </button>
        ))}
      </div>

      {!installed && (
        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <div className="flex items-center gap-1.5">
            <span className="text-[11px] text-slate-500">下载源：</span>
            <select
              value={mirror}
              disabled={busy}
              onChange={(e) =>
                setMirror(e.target.value as "github" | "gh_proxy")
              }
              className="rounded-lg border border-slate-200 bg-white px-2 py-1 text-[11px] outline-none dark:border-slate-700 dark:bg-slate-900"
            >
              <option value="gh_proxy">国内加速代理 (推荐)</option>
              <option value="github">GitHub 官方直连</option>
            </select>
          </div>

          <button
            type="button"
            disabled={busy}
            onClick={() => void installRapidOcrEngine(mirror)}
            className="inline-flex items-center gap-1.5 rounded-lg bg-gradient-to-r from-indigo-500 to-sky-500 px-3 py-1.5 text-xs font-medium text-white shadow-xs transition hover:opacity-95 disabled:opacity-50"
          
            aria-label="一键下载 RapidOCR"
          >
            {busy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Download className="h-3.5 w-3.5" />
            )}
            {busy ? "安装中..." : "一键下载 RapidOCR"}
          </button>
        </div>
      )}

      {installed && (
        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <span className="text-[11px] text-slate-500 dark:text-slate-400">
            占用空间：{formatMb(status?.dirSizeBytes ?? 0)}
          </span>

          <div className="flex items-center gap-1.5">
            {status?.running && (
              <button
                type="button"
                disabled={busy}
                onClick={() => void stopRapidOcrEngine()}
                className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2 py-1 text-[11px] text-slate-600 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
              
                aria-label="停止 RapidOCR 进程"
              >
                <Square className="h-3 w-3" />
                停止进程
              </button>
            )}

            <button
              type="button"
              disabled={busy}
              onClick={() => {
                if (!confirmDelete) {
                  setConfirmDelete(true);
                } else {
                  setConfirmDelete(false);
                  void deleteRapidOcrEngine();
                }
              }}
              className={`inline-flex items-center gap-1 rounded-lg px-2 py-1 text-[11px] transition disabled:opacity-50 ${
                confirmDelete
                  ? "bg-rose-500 font-medium text-white"
                  : "text-rose-500 hover:bg-rose-50 dark:hover:bg-rose-950/40"
              }`}
            
              aria-label={confirmDelete ? "确认删除 RapidOCR" : "删除 RapidOCR"}
            >
              <Trash2 className="h-3 w-3" />
              {confirmDelete ? "确认删除?" : "删除"}
            </button>
          </div>
        </div>
      )}

      {progress && (
        <div className="space-y-1 pt-0.5">
          <div className="flex items-center justify-between text-[11px] text-indigo-700 dark:text-indigo-300">
            <span>{progress.message}</span>
            <span className="font-mono">
              {progress.total > 0
                ? `${formatMb(progress.downloaded)} / ${formatMb(progress.total)} (${progress.percent}%)`
                : `${progress.percent}%`}
            </span>
          </div>
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-indigo-200/70 dark:bg-indigo-900/60">
            <div
              style={{ width: `${progress.percent}%` }}
              className="h-full bg-indigo-500 transition-all duration-150"
            />
          </div>
        </div>
      )}

      {error && (
        <div className="rounded-lg border border-rose-200 bg-rose-50 px-2.5 py-1.5 text-[11px] text-rose-600 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300">
          {error}
        </div>
      )}
    </section>
  );
}
