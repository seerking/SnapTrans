import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useShallow } from "zustand/react/shallow";
import { Cloud, Loader2 } from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import { formatIpcError } from "../utils/format";

export function RemoteOcrCard() {
  const { ocrEngine, ocrRemoteUrl, hasOcrRemoteKey, updateConfig } = useAppStore(
    useShallow((s) => ({
      ocrEngine: s.config.ocrEngine,
      ocrRemoteUrl: s.config.ocrRemoteUrl ?? "https://ocr.0910.men",
      hasOcrRemoteKey: Boolean(s.config.hasOcrRemoteKey),
      updateConfig: s.updateConfig,
    }))
  );

  const [urlDraft, setUrlDraft] = useState(ocrRemoteUrl);
  const [keyDraft, setKeyDraft] = useState("");
  const [testing, setTesting] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; msg: string } | null>(null);

  useEffect(() => {
    setUrlDraft(ocrRemoteUrl);
  }, [ocrRemoteUrl]);

  if (ocrEngine !== "remote_ocr") {
    return null;
  }

  const handleSave = async () => {
    setSaving(true);
    try {
      const trimmedKey = keyDraft.trim();
      await updateConfig({
        ocrRemoteUrl: urlDraft.trim() || "https://ocr.0910.men",
        ocrRemoteKey: trimmedKey,
        hasOcrRemoteKey: Boolean(trimmedKey) || hasOcrRemoteKey,
      });
      if (trimmedKey) {
        setKeyDraft("");
      }
    } finally {
      setSaving(false);
    }
  };

  const handleClearKey = async () => {
    setSaving(true);
    try {
      setKeyDraft("");
      await updateConfig({
        ocrRemoteUrl: urlDraft.trim() || "https://ocr.0910.men",
        ocrRemoteKey: "",
        hasOcrRemoteKey: false,
      });
    } finally {
      setSaving(false);
    }
  };

  const handleTest = async () => {
    setTesting(true);
    setTestResult(null);
    try {
      const url = urlDraft.trim() || "https://ocr.0910.men";
      const key = keyDraft.trim();
      await updateConfig({
        ocrRemoteUrl: url,
        ocrRemoteKey: key,
        hasOcrRemoteKey: Boolean(key) || hasOcrRemoteKey,
      });
      if (key) {
        setKeyDraft("");
      }
      const res = await invoke<string>("test_remote_ocr", {
        baseUrl: url,
        apiKey: key,
      });
      setTestResult({ ok: true, msg: res });
    } catch (e) {
      setTestResult({ ok: false, msg: formatIpcError(e) });
    } finally {
      setTesting(false);
    }
  };

  return (
    <section className="space-y-2.5 rounded-xl border border-sky-200/80 bg-sky-50/40 p-3 dark:border-sky-900/60 dark:bg-sky-950/20">
      <div className="flex items-start justify-between gap-2">
        <div className="space-y-0.5">
          <div className="flex items-center gap-1.5">
            <Cloud className="h-3.5 w-3.5 text-sky-600 dark:text-sky-400" />
            <h2 className="font-semibold text-slate-800 dark:text-slate-100">
              远程 OCR 服务配置
            </h2>
          </div>
          <p className="text-[11px] text-slate-500 dark:text-slate-400">
            截图会上传到下方服务器
            {(() => {
              try {
                return `（${new URL(urlDraft.trim() || ocrRemoteUrl).host}）`;
              } catch {
                return "";
              }
            })()}
            做识别
            {(urlDraft.trim() || ocrRemoteUrl).includes("ocr.0910.men")
              ? "，当前为默认第三方服务器，并非本机"
              : ""}
            ；不想让图片离开设备请用本地 RapidOCR。公网地址必须使用 https。
          </p>
        </div>
      </div>

      <div className="space-y-2">
        <label className="block space-y-1">
          <span className="text-[11px] font-medium text-slate-600 dark:text-slate-300">
            服务器地址
          </span>
          <input
            type="text"
            value={urlDraft}
            onChange={(e) => setUrlDraft(e.target.value)}
            onBlur={() => void handleSave()}
            placeholder="https://ocr.0910.men"
            className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 outline-none focus:border-sky-500 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
          />
        </label>

        <label className="block space-y-1">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[11px] font-medium text-slate-600 dark:text-slate-300">
              API Token
            </span>
            {hasOcrRemoteKey && !keyDraft && (
              <span className="inline-flex items-center gap-1 text-[10px] text-emerald-600 dark:text-emerald-400">
                已加密保存
                <button
                  type="button"
                  onClick={() => void handleClearKey()}
                  className="text-slate-400 underline hover:text-rose-500"
                
                  aria-label="清除远程 OCR Token"
                >
                  清除
                </button>
              </span>
            )}
          </div>
          <input
            type="password"
            value={keyDraft}
            onChange={(e) => setKeyDraft(e.target.value)}
            onBlur={() => void handleSave()}
            placeholder={
              hasOcrRemoteKey
                ? "已加密保存（留空保持不变，输入新 Token 将覆盖）"
                : "输入 Bearer Token（落盘自动 DPAPI 加密）"
            }
            className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs text-slate-800 outline-none focus:border-sky-500 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
          />
        </label>
      </div>

      <div className="flex items-center justify-between gap-2 pt-0.5">
        <div className="min-w-0 flex-1 text-[11px]">
          {testResult && (
            <span
              className={
                testResult.ok
                  ? "text-emerald-600 dark:text-emerald-400"
                  : "text-rose-600 dark:text-rose-400"
              }
            >
              {testResult.msg}
            </span>
          )}
        </div>

        <button
          type="button"
          disabled={testing || saving}
          onClick={() => void handleTest()}
          className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-sky-600 px-3 py-1 text-[11px] font-medium text-white transition hover:bg-sky-700 disabled:opacity-50"
        
          aria-label="测试远程 OCR 连接"
        >
          {testing && <Loader2 className="h-3 w-3 animate-spin" />}
          {testing ? "测试中..." : "测试连接"}
        </button>
      </div>
    </section>
  );
}
