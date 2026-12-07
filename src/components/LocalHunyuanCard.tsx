import { useEffect, useState } from "react";
import {
  CheckCircle2,
  Cpu,
  Download,
  Loader2,
  Play,
  Square,
  Trash2,
} from "lucide-react";
import {
  deleteLocalHunyuanModel,
  getLocalLlmStatus,
  installLocalHunyuan,
  startLocalHunyuan,
  stopLocalHunyuan,
  subscribeLocalLlmProgress,
} from "../services/tauri";
import type {
  LocalLlmProgressEvent,
  LocalLlmStatus,
} from "../types/translator";
import { useAppStore } from "../store/useAppStore";

function formatMb(bytes: number): string {
  if (!bytes) return "0 MB";
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function LocalHunyuanCard() {
  const { config, setActiveProvider } = useAppStore();
  const [status, setStatus] = useState<LocalLlmStatus | null>(null);
  const [mirror, setMirror] = useState<"hf_mirror" | "huggingface">("hf_mirror");
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<LocalLlmProgressEvent | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    void getLocalLlmStatus().then(setStatus).catch(() => {});

    let unlisten: (() => void) | undefined;
    void subscribeLocalLlmProgress((ev) => {
      setProgress(ev);
    }).then((fn) => {
      unlisten = fn;
    });

    return () => {
      unlisten?.();
    };
  }, []);

  const ready = Boolean(status?.runtimeInstalled && status?.modelInstalled);
  const isCurrentEngine = config.activeProviderId === "hunyuan-local";

  const handleInstall = async () => {
    setBusy(true);
    setError(null);
    setProgress({
      stage: "runtime",
      downloaded: 0,
      total: 0,
      percent: 0,
      message: "正在初始化下载...",
    });
    try {
      const next = await installLocalHunyuan(mirror);
      setStatus(next);
      setProgress(null);
      await setActiveProvider("hunyuan-local");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setProgress(null);
    } finally {
      setBusy(false);
    }
  };

  const handleStart = async () => {
    setBusy(true);
    setError(null);
    try {
      const next = await startLocalHunyuan();
      setStatus(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    setBusy(true);
    setError(null);
    try {
      const next = await stopLocalHunyuan();
      setStatus(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDelete = async () => {
    setBusy(true);
    setError(null);
    try {
      const next = await deleteLocalHunyuanModel();
      setStatus(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="space-y-2.5 rounded-xl border border-teal-200/80 bg-teal-50/40 p-3 dark:border-teal-900/60 dark:bg-teal-950/20">
      <div className="flex items-start justify-between gap-2">
        <div className="space-y-0.5">
          <div className="flex items-center gap-1.5">
            <Cpu className="h-3.5 w-3.5 text-teal-600 dark:text-teal-400" />
            <h2 className="font-semibold text-slate-800 dark:text-slate-100">
              腾讯混元离线模型（HY-MT1.5-1.8B）
            </h2>
          </div>
          <p className="text-[11px] text-slate-500 dark:text-slate-400">
            完全免费离线 · 33 语种 · Q4_K_M 约 1.1 GB · 纯 CPU 可实时吐字
          </p>
        </div>

        <span
          className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium ${
            status?.serverRunning
              ? "bg-emerald-100 text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300"
              : ready
                ? "bg-sky-100 text-sky-700 dark:bg-sky-500/20 dark:text-sky-300"
                : "bg-slate-200/80 text-slate-600 dark:bg-slate-800 dark:text-slate-400"
          }`}
        >
          {status?.serverRunning
            ? `运行中 :${status.serverPort}`
            : ready
              ? "已就绪（按需启动）"
              : "未安装"}
        </span>
      </div>

      {!ready && (
        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <div className="flex items-center gap-1.5">
            <span className="text-[11px] text-slate-500">下载源：</span>
            <select
              value={mirror}
              disabled={busy}
              onChange={(e) =>
                setMirror(e.target.value as "hf_mirror" | "huggingface")
              }
              className="rounded-lg border border-slate-200 bg-white px-2 py-1 text-[11px] outline-none dark:border-slate-700 dark:bg-slate-900"
            >
              <option value="hf_mirror">国内镜像 (hf-mirror，推荐)</option>
              <option value="huggingface">HuggingFace 官方</option>
            </select>
          </div>

          <button
            type="button"
            disabled={busy}
            onClick={() => void handleInstall()}
            className="inline-flex items-center gap-1.5 rounded-lg bg-gradient-to-r from-teal-500 to-sky-500 px-3 py-1.5 text-xs font-medium text-white shadow-xs transition hover:opacity-95 disabled:opacity-50"
          >
            {busy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <Download className="h-3.5 w-3.5" />
            )}
            {busy ? "安装中..." : "一键下载并启用"}
          </button>
        </div>
      )}

      {ready && (
        <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
          <span className="text-[11px] text-slate-500 dark:text-slate-400">
            模型文件：{formatMb(status?.modelSizeBytes ?? 0)}
          </span>

          <div className="flex items-center gap-1.5">
            {!isCurrentEngine && (
              <button
                type="button"
                disabled={busy}
                onClick={() => void setActiveProvider("hunyuan-local")}
                className="inline-flex items-center gap-1 rounded-lg bg-teal-600 px-2.5 py-1 text-[11px] font-medium text-white transition hover:bg-teal-700 disabled:opacity-50"
              >
                <CheckCircle2 className="h-3 w-3" />
                设为当前引擎
              </button>
            )}

            {status?.serverRunning ? (
              <button
                type="button"
                disabled={busy}
                onClick={() => void handleStop()}
                className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2 py-1 text-[11px] text-slate-600 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
              >
                <Square className="h-3 w-3" />
                停止释放内存
              </button>
            ) : (
              <button
                type="button"
                disabled={busy}
                onClick={() => void handleStart()}
                className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2 py-1 text-[11px] text-slate-700 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
              >
                {busy ? (
                  <Loader2 className="h-3 w-3 animate-spin" />
                ) : (
                  <Play className="h-3 w-3" />
                )}
                预热启动
              </button>
            )}

            <button
              type="button"
              disabled={busy}
              onClick={() => void handleDelete()}
              title="删除本地模型释放磁盘空间"
              className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-[11px] text-rose-500 transition hover:bg-rose-50 disabled:opacity-50 dark:hover:bg-rose-950/40"
            >
              <Trash2 className="h-3 w-3" />
              删除
            </button>
          </div>
        </div>
      )}

      {progress && (
        <div className="space-y-1 pt-0.5">
          <div className="flex items-center justify-between text-[11px] text-teal-700 dark:text-teal-300">
            <span>{progress.message}</span>
            <span className="font-mono">
              {progress.total > 0
                ? `${formatMb(progress.downloaded)} / ${formatMb(progress.total)} (${progress.percent}%)`
                : `${progress.percent}%`}
            </span>
          </div>
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-teal-200/70 dark:bg-teal-900/60">
            <div
              style={{ width: `${progress.percent}%` }}
              className="h-full bg-teal-500 transition-all duration-150"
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
