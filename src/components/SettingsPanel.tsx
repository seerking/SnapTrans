import { useEffect, useMemo, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import {
  ArrowLeft,
  Download,
  Eye,
  EyeOff,
  FileDown,
  Loader2,
  PlugZap,
  Plus,
  RefreshCw,
  Save,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import type {
  ProviderConfig,
  ProviderKind,
  SelectionMode,
} from "../types/translator";
import { exportDiagnostics, testProviderConnection } from "../services/tauri";
import { formatMb, formatIpcError } from "../utils/format";
import { ShortcutRecorder } from "./ShortcutRecorder";
import { LocalHunyuanCard } from "./LocalHunyuanCard";
import { RapidOcrCard } from "./RapidOcrCard";
import { RemoteOcrCard } from "./RemoteOcrCard";
import { SyncSettingsCard } from "./SyncSettingsCard";

const LLM_PRESETS = [
  {
    name: "DeepSeek",
    baseUrl: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
  },
  {
    name: "通义千问",
    baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    model: "qwen-plus",
  },
  {
    name: "Kimi",
    baseUrl: "https://api.moonshot.cn/v1",
    model: "moonshot-v1-8k",
  },
  {
    name: "智谱 GLM",
    baseUrl: "https://open.bigmodel.cn/api/paas/v4",
    model: "glm-4-flash",
  },
  {
    name: "OpenRouter",
    baseUrl: "https://openrouter.ai/api/v1",
    model: "openai/gpt-4o-mini",
  },
  {
    name: "Ollama 本地",
    baseUrl: "http://127.0.0.1:11434/v1",
    model: "qwen2.5:7b",
  },
] as const;

export function SettingsPanel() {
  const {
    config,
    configLoaded,
    activeTab,
    updateInfo,
    checkingUpdate,
    updateProgress,
    updateError,
    setActiveView,
    setSettingsTab,
    updateConfig,
    upsertProvider,
    removeProvider,
    checkForUpdates,
    installUpdate,
  } = useAppStore(
    useShallow((s) => ({
      config: s.config,
      configLoaded: s.configLoaded,
      activeTab: s.settingsTab,
      updateInfo: s.updateInfo,
      checkingUpdate: s.checkingUpdate,
      updateProgress: s.updateProgress,
      updateError: s.updateError,
      setActiveView: s.setActiveView,
      setSettingsTab: s.setSettingsTab,
      updateConfig: s.updateConfig,
      upsertProvider: s.upsertProvider,
      removeProvider: s.removeProvider,
      checkForUpdates: s.checkForUpdates,
      installUpdate: s.installUpdate,
    }))
  );

  const editableProviders = useMemo(
    () => config.providers.filter((p) => p.kind !== "local_hunyuan"),
    [config.providers]
  );

  const [selectedId, setSelectedId] = useState<string>(
    editableProviders[0]?.id ?? ""
  );
  const [draft, setDraft] = useState<ProviderConfig | null>(null);
  const [showApiKey, setShowApiKey] = useState(false);
  const [savedTip, setSavedTip] = useState(false);
  const [testing, setTesting] = useState(false);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [excludedInput, setExcludedInput] = useState(
    (config.excludedApps ?? []).join(", ")
  );
  const [testResult, setTestResult] = useState<{
    ok: boolean;
    message: string;
  } | null>(null);
  const [exportingDiagnostics, setExportingDiagnostics] = useState(false);
  const [diagnosticsResult, setDiagnosticsResult] = useState<{
    ok: boolean;
    message: string;
  } | null>(null);

  const handleExportDiagnostics = async () => {
    setExportingDiagnostics(true);
    setDiagnosticsResult(null);
    try {
      const path = await exportDiagnostics();
      setDiagnosticsResult({ ok: true, message: `已保存到：${path}` });
    } catch (err) {
      setDiagnosticsResult({ ok: false, message: formatIpcError(err) });
    } finally {
      setExportingDiagnostics(false);
    }
  };

  const savedTimerRef = useRef<number | null>(null);

  // Keep draft synchronized once config finishes loading (prevents cold-start empty-key overwrite)
  useEffect(() => {
    if (!configLoaded) return;
    const matched =
      editableProviders.find((p) => p.id === selectedId) ??
      editableProviders[0] ??
      null;
    if (matched) {
      setSelectedId(matched.id);
      setDraft({ ...matched });
    } else {
      setDraft(null);
    }
  }, [configLoaded, selectedId, editableProviders]);

  useEffect(() => {
    setExcludedInput((config.excludedApps ?? []).join(", "));
  }, [config.excludedApps]);

  useEffect(() => {
    return () => {
      if (savedTimerRef.current) {
        window.clearTimeout(savedTimerRef.current);
      }
    };
  }, []);

  const selectProvider = (provider: ProviderConfig) => {
    setSelectedId(provider.id);
    setDraft({ ...provider });
    setShowApiKey(false);
    setTestResult(null);
  };

  const safeUpdateConfig = async (partial: Parameters<typeof updateConfig>[0]) => {
    setSettingsError(null);
    try {
      await updateConfig(partial);
    } catch (err) {
      setSettingsError(formatIpcError(err));
    }
  };

  const handleSaveExcludedApps = () => {
    const parsed = excludedInput
      .split(/[,，;\s]+/)
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean);
    void safeUpdateConfig({ excludedApps: Array.from(new Set(parsed)) });
  };

  const handleAddProvider = async () => {
    const created: ProviderConfig = {
      id: `custom_${Date.now()}`,
      name: "自定义大模型",
      kind: "openai_compatible",
      enabled: true,
      baseUrl: "https://api.deepseek.com/v1",
      apiKey: "",
      model: "deepseek-chat",
      systemPrompt:
        "Translate the user's text naturally into the target language. Output only the translation.",
    };
    try {
      await upsertProvider(created);
      selectProvider(created);
    } catch (err) {
      setTestResult({
        ok: false,
        message: formatIpcError(err),
      });
    }
  };

  const handleSaveProvider = async () => {
    if (!draft || !configLoaded) return;
    try {
      await upsertProvider(draft);
      setSavedTip(true);
      if (savedTimerRef.current) {
        window.clearTimeout(savedTimerRef.current);
      }
      savedTimerRef.current = window.setTimeout(() => setSavedTip(false), 1500);
    } catch (err) {
      setTestResult({
        ok: false,
        message: formatIpcError(err),
      });
    }
  };

  const handleDeleteProvider = async () => {
    if (!draft || editableProviders.length <= 1) return;
    const deletingId = draft.id;
    try {
      await removeProvider(deletingId);
      const fallback = editableProviders.find((p) => p.id !== deletingId);
      setSelectedId(fallback?.id ?? "");
      setDraft(fallback ? { ...fallback } : null);
      setTestResult(null);
    } catch (err) {
      setTestResult({
        ok: false,
        message: formatIpcError(err),
      });
    }
  };

  const handleTestConnection = async () => {
    if (!draft || testing) return;
    setTesting(true);
    setTestResult(null);
    try {
      const msg = await testProviderConnection(draft);
      setTestResult({ ok: true, message: msg });
    } catch (err) {
      setTestResult({
        ok: false,
        message: formatIpcError(err),
      });
    } finally {
      setTesting(false);
    }
  };

  const currentSelectionMode: SelectionMode = !config.mouseSelectionTranslate
    ? "shortcut_only"
    : config.selectionMode ?? "toolbar";

  return (
    <div className="flex h-full flex-col overflow-hidden rounded-2xl border border-slate-200/90 bg-white shadow-2xl dark:border-slate-700/80 dark:bg-slate-900">
      {/* Header */}
      <header
        data-tauri-drag-region
        className="flex items-center justify-between border-b border-slate-200/70 px-3.5 py-2.5 select-none dark:border-slate-800"
      >
        <button
          type="button"
          onClick={() => setActiveView("translator")}
          className="inline-flex items-center gap-1.5 rounded-lg px-2 py-1 text-xs font-medium text-slate-600 transition hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800"
        
          aria-label="返回翻译页"
        >
          <ArrowLeft className="h-4 w-4" />
          返回
        </button>
        <span className="text-sm font-semibold text-slate-800 dark:text-slate-100">
          设置
        </span>
        <div className="w-14" />
      </header>

      {/* Top Tabs */}
      <nav className="grid grid-cols-3 gap-1 border-b border-slate-100 bg-slate-50/70 p-1.5 text-xs dark:border-slate-800 dark:bg-slate-900/60">
        {(
          [
            { id: "offline", label: "离线与更新" },
            { id: "shortcuts", label: "快捷键与划词" },
            { id: "providers", label: "云端 API" },
          ] as const
        ).map((tab) => (
          <button
            key={tab.id}
            type="button"
            onClick={() => setSettingsTab(tab.id)}
            className={`rounded-lg py-1.5 font-medium transition ${
              activeTab === tab.id
                ? "bg-white text-sky-600 shadow-xs dark:bg-slate-800 dark:text-sky-400"
                : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
            }`}
          
            aria-label={tab.label}
          >
            {tab.label}
          </button>
        ))}
      </nav>

      <div className="flex-1 space-y-3.5 overflow-y-auto p-3.5 text-xs">
        {settingsError && (
          <div className="rounded-lg border border-rose-200 bg-rose-50 px-2.5 py-1.5 text-[11px] text-rose-600 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300">
            {settingsError}
          </div>
        )}

        <div className={activeTab === "offline" ? "space-y-3.5" : "hidden"}>
          <RapidOcrCard />
          <RemoteOcrCard />
          <LocalHunyuanCard />

          <section className="space-y-2.5 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3 dark:border-slate-800 dark:bg-slate-800/40">
            <div className="flex items-center justify-between">
              <div>
                <h2 className="font-semibold text-slate-700 dark:text-slate-200">
                  在线更新
                </h2>
                <p className="text-[11px] text-slate-500 dark:text-slate-400">
                  当前版本：v{updateInfo?.currentVersion ?? "0.9.0"}
                  {updateInfo && !updateInfo.hasUpdate && "（已是最新）"}
                </p>
              </div>

              <button
                type="button"
                disabled={checkingUpdate || !!updateProgress}
                onClick={() => void checkForUpdates(false)}
                className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
              
                aria-label="检查更新"
              >
                {checkingUpdate ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <RefreshCw className="h-3.5 w-3.5" />
                )}
                检查更新
              </button>
            </div>

            {updateError && (
              <div className="rounded-lg border border-rose-200 bg-rose-50 px-2.5 py-1.5 text-[11px] text-rose-600 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300">
                {updateError}
              </div>
            )}

            {updateInfo?.hasUpdate && (
              <div className="space-y-2 rounded-lg border border-sky-200 bg-sky-50/70 p-2.5 dark:border-sky-900/60 dark:bg-sky-950/30">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-sky-700 dark:text-sky-300">
                    发现新版本 v{updateInfo.latestVersion}{" "}
                    {updateInfo.assetSize
                      ? `(${formatMb(updateInfo.assetSize)})`
                      : ""}
                  </span>
                  {updateInfo.downloadUrl && (
                    <button
                      type="button"
                      disabled={!!updateProgress}
                      onClick={() => void installUpdate()}
                      className="inline-flex items-center gap-1 rounded-lg bg-gradient-to-r from-sky-500 to-teal-500 px-2.5 py-1 text-xs font-medium text-white shadow-xs transition hover:opacity-95 disabled:opacity-50"
                    
                      aria-label="下载并安装更新"
                    >
                      {updateProgress ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <Download className="h-3.5 w-3.5" />
                      )}
                      {updateProgress
                        ? updateProgress.status === "installing"
                          ? "正在启动安装..."
                          : `下载中 ${updateProgress.percent}%`
                        : "下载并安装"}
                    </button>
                  )}
                </div>

                {updateProgress && (
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-sky-200/70 dark:bg-sky-900/60">
                    <div
                      style={{ width: `${updateProgress.percent}%` }}
                      className="h-full bg-sky-500 transition-all duration-150"
                    />
                  </div>
                )}

                {updateInfo.releaseNotes && (
                  <pre className="max-h-24 overflow-y-auto whitespace-pre-wrap font-sans text-[11px] leading-relaxed text-slate-600 dark:text-slate-300">
                    {updateInfo.releaseNotes}
                  </pre>
                )}
              </div>
            )}
          </section>

          <section className="space-y-2.5 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3 dark:border-slate-800 dark:bg-slate-800/40">
            <div className="flex items-center justify-between">
              <div>
                <h2 className="font-semibold text-slate-700 dark:text-slate-200">
                  诊断与日志
                </h2>
                <p className="text-[11px] text-slate-500 dark:text-slate-400">
                  本地日志仅记录事件、错误码与耗时，不含原文、译文、截图或 API Key
                </p>
              </div>

              <button
                type="button"
                disabled={exportingDiagnostics}
                onClick={() => void handleExportDiagnostics()}
                className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
              
                aria-label="导出诊断报告"
              >
                {exportingDiagnostics ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <FileDown className="h-3.5 w-3.5" />
                )}
                导出诊断报告
              </button>
            </div>

            <p className="text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
              报告为文本文件，保存到下载目录，包含版本、系统、引擎状态、脱敏配置摘要与最近日志；反馈问题时可附上该文件。
            </p>

            {diagnosticsResult && (
              <div
                className={`rounded-lg border px-2.5 py-1.5 text-[11px] break-all ${
                  diagnosticsResult.ok
                    ? "border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-900/60 dark:bg-emerald-950/40 dark:text-emerald-300"
                    : "border-rose-200 bg-rose-50 text-rose-600 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300"
                }`}
              >
                {diagnosticsResult.message}
              </div>
            )}
          </section>
        </div>

        {activeTab === "shortcuts" && (
          <section className="space-y-3 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3 dark:border-slate-800 dark:bg-slate-800/40">
            <div className="flex items-center justify-between">
              <h2 className="font-semibold text-slate-700 dark:text-slate-200">
                全局快捷键（点击后直接按键盘录入）
              </h2>
              <span className="text-[10px] text-slate-400">修改后立即生效</span>
            </div>

            <div className="grid grid-cols-3 gap-2">
              <ShortcutRecorder
                label="截图 OCR"
                value={config.shortcuts.screenshot}
                onChange={(val) =>
                  updateConfig({
                    shortcuts: { ...config.shortcuts, screenshot: val },
                  })
                }
              />
              <ShortcutRecorder
                label="划词翻译"
                value={config.shortcuts.selection}
                onChange={(val) =>
                  updateConfig({
                    shortcuts: { ...config.shortcuts, selection: val },
                  })
                }
              />
              <ShortcutRecorder
                label="呼出窗口"
                value={config.shortcuts.toggleWindow}
                onChange={(val) =>
                  updateConfig({
                    shortcuts: { ...config.shortcuts, toggleWindow: val },
                  })
                }
              />
            </div>

            {/* Screenshot interaction mode */}
            <div className="space-y-1.5 border-t border-slate-200/70 pt-2.5 dark:border-slate-700/60">
              <div className="flex items-center justify-between">
                <span className="font-medium text-slate-700 dark:text-slate-200">
                  截图交互模式（原生极速遮罩 · 支持窗口自动吸附与放大镜）
                </span>
              </div>
              <div className="grid grid-cols-2 gap-1.5">
                {(
                  [
                    {
                      id: "adjustable",
                      label: "微调选区 + 工具条 (推荐)",
                      desc: "松手可调大小/1px微调，双击或回车翻译，支持复制图/保存",
                    },
                    {
                      id: "instant",
                      label: "极速直译模式",
                      desc: "单击选窗或拖拽松手后立即识别翻译，零多余点击",
                    },
                  ] as const
                ).map((item) => {
                  const active = (config.screenshotMode ?? "adjustable") === item.id;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      onClick={() =>
                        void safeUpdateConfig({ screenshotMode: item.id })
                      }
                      className={`rounded-lg border px-2.5 py-2 text-left transition ${
                        active
                          ? "border-sky-500 bg-sky-50 text-sky-700 dark:bg-sky-500/20 dark:text-sky-300"
                          : "border-slate-200 bg-white text-slate-600 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
                      }`}
                    
                      aria-label={item.label}
                    >
                      <div className="text-[11px] font-medium">{item.label}</div>
                      <div className="mt-0.5 text-[10px] opacity-75">{item.desc}</div>
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Selection trigger modes */}
            <div className="space-y-1.5 border-t border-slate-200/70 pt-2.5 dark:border-slate-700/60">
              <span className="font-medium text-slate-700 dark:text-slate-200">
                鼠标划词触发方式（自动排除终端与资源管理器）
              </span>
              <div className="grid grid-cols-2 gap-1.5">
                {(
                  [
                    {
                      id: "toolbar",
                      label: "迷你工具条（推荐）",
                      desc: "划词贴选区弹出：翻译 / 复制 + 下方开启的可选动作",
                    },
                    {
                      id: "badge",
                      label: "小图标浮标 (防误触)",
                      desc: "左键快速翻译，右键展开圆形快捷盘",
                    },
                    {
                      id: "radial",
                      label: "圆形快捷盘",
                      desc: "划词弹圆盘：翻译 / 复制 + 下方开启的可选动作",
                    },
                    {
                      id: "auto",
                      label: "松手直接弹窗",
                      desc: "选中松手立即弹出翻译窗",
                    },
                    {
                      id: "shortcut_only",
                      label: "仅快捷键触发",
                      desc: "卸载鼠标钩子，零常驻开销",
                    },
                  ] as const
                ).map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() =>
                      void safeUpdateConfig({
                        selectionMode: item.id,
                        mouseSelectionTranslate: item.id !== "shortcut_only",
                      })
                    }
                    className={`rounded-lg border px-2.5 py-2 text-left transition ${
                      currentSelectionMode === item.id
                        ? "border-sky-500 bg-sky-50 text-sky-700 dark:bg-sky-500/20 dark:text-sky-300"
                        : "border-slate-200 bg-white text-slate-600 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
                    }`}
                  
                    aria-label={item.label}
                  >
                    <div className="text-[11px] font-medium">{item.label}</div>
                    <div className="mt-0.5 text-[10px] opacity-75">{item.desc}</div>
                  </button>
                ))}
              </div>
            </div>

            {/* Optional quick-action toggles (translate + copy always on) */}
            <div className="space-y-1.5 border-t border-slate-200/70 pt-2.5 dark:border-slate-700/60">
              <span className="font-medium text-slate-700 dark:text-slate-200">
                可选动作（翻译 / 复制始终保留）
              </span>
              <div className="grid grid-cols-2 gap-1.5">
                {(
                  [
                    { key: "showExplain", label: "解释", desc: "工具条/圆盘 + 译后「解释术语」" },
                    { key: "showPolish", label: "润色", desc: "工具条/圆盘 + 译后「更口语/更正式」" },
                    { key: "showSummarize", label: "总结", desc: "工具条/圆盘 + 译后「精简要点」" },
                    { key: "showSpeak", label: "朗读", desc: "工具条/圆盘 + 原文/译文朗读按钮" },
                  ] as const
                ).map((item) => (
                  <label
                    key={item.key}
                    className="flex cursor-pointer items-start gap-2 rounded-lg border border-slate-200 bg-white px-2.5 py-2 text-slate-600 transition hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
                  >
                    <input
                      type="checkbox"
                      checked={config[item.key] !== false}
                      onChange={(e) =>
                        void safeUpdateConfig({ [item.key]: e.target.checked })
                      }
                      className="mt-0.5 rounded accent-sky-500"
                      aria-label={`显示${item.label}`}
                    />
                    <span>
                      <span className="block text-[11px] font-medium">
                        {item.label}
                      </span>
                      <span className="mt-0.5 block text-[10px] opacity-75">
                        {item.desc}
                      </span>
                    </span>
                  </label>
                ))}
              </div>
            </div>

            {/* Custom excluded apps */}
            <div className="space-y-1 border-t border-slate-200/70 pt-2.5 dark:border-slate-700/60">
              <span className="font-medium text-slate-700 dark:text-slate-200">
                自定义划词排除应用（进程名，逗号分隔）
              </span>
              <div className="flex gap-1.5">
                <input
                  value={excludedInput}
                  onChange={(e) => setExcludedInput(e.target.value)}
                  onBlur={handleSaveExcludedApps}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") handleSaveExcludedApps();
                  }}
                  placeholder="例如: figma.exe, photoshop.exe, mstsc.exe"
                  className="flex-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1 font-mono text-[11px] outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-900"
                />
              </div>
            </div>

            <div className="space-y-1.5 border-t border-slate-200/70 pt-2.5 dark:border-slate-700/60">
              <div className="flex items-center justify-between gap-2">
                <span className="font-medium text-slate-600 dark:text-slate-300">
                  界面外观主题
                </span>
                <div className="inline-flex rounded-lg border border-slate-200 bg-white p-0.5 dark:border-slate-700 dark:bg-slate-900">
                  {(
                    [
                      { id: "system", label: "跟随系统" },
                      { id: "light", label: "浅色" },
                      { id: "dark", label: "深色" },
                    ] as const
                  ).map((opt) => {
                    const active = (config.themeMode ?? "system") === opt.id;
                    return (
                      <button
                        key={opt.id}
                        type="button"
                        onClick={() => void safeUpdateConfig({ themeMode: opt.id })}
                        className={`rounded-md px-2.5 py-0.5 text-[11px] font-medium transition ${
                          active
                            ? "bg-sky-500 text-white shadow-xs"
                            : "text-slate-600 hover:text-slate-900 dark:text-slate-300 dark:hover:text-white"
                        }`}
                      
                        aria-label={opt.label}
                      >
                        {opt.label}
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>

            <div className="space-y-2 border-t border-slate-200/70 pt-2.5 dark:border-slate-700/60">
              <label className="flex items-center gap-2 text-slate-600 dark:text-slate-300">
                <input
                  type="checkbox"
                  checked={config.autoUnwrapLines}
                  onChange={(e) =>
                    void safeUpdateConfig({ autoUnwrapLines: e.target.checked })
                  }
                  className="rounded accent-sky-500"
                />
                自动合并 PDF / OCR 断行（减少英文论文碎片换行）
              </label>
              <label className="flex items-center gap-2 text-slate-600 dark:text-slate-300">
                <input
                  type="checkbox"
                  checked={config.launchAtStartup}
                  onChange={(e) =>
                    void safeUpdateConfig({ launchAtStartup: e.target.checked })
                  }
                  className="rounded accent-sky-500"
                />
                开机自动启动（静默常驻系统托盘）
              </label>
              <label className="flex items-center gap-2 text-slate-600 dark:text-slate-300">
                <input
                  type="checkbox"
                  checked={config.clipboardWatch}
                  onChange={(e) =>
                    void safeUpdateConfig({ clipboardWatch: e.target.checked })
                  }
                  className="rounded accent-sky-500"
                />
                开启剪贴板监听自动翻译
              </label>
              <label className="flex items-center gap-2 text-slate-600 dark:text-slate-300">
                <input
                  type="checkbox"
                  checked={config.autoHideOnBlur}
                  onChange={(e) =>
                    void safeUpdateConfig({ autoHideOnBlur: e.target.checked })
                  }
                  className="rounded accent-sky-500"
                />
                失焦自动隐藏（未置顶时，设置页内自动暂停隐藏）
              </label>
            </div>
          </section>
        )}

        {activeTab === "providers" && (
          <>
          <section className="space-y-2.5 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3 dark:border-slate-800 dark:bg-slate-800/40">
            <div className="flex items-center justify-between">
              <div className="flex items-center gap-1.5">
                <h2 className="font-semibold text-slate-700 dark:text-slate-200">
                  云端 / 自定义大模型 API
                </h2>
                <span
                  title="API Key 经 Windows DPAPI 加密后存储于本地"
                  className="inline-flex items-center gap-0.5 rounded-full bg-emerald-100 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 dark:bg-emerald-500/20 dark:text-emerald-300"
                >
                  <ShieldCheck className="h-3 w-3" />
                  DPAPI 加密
                </span>
              </div>
              <button
                type="button"
                disabled={!configLoaded}
                onClick={() => void handleAddProvider()}
                className="inline-flex items-center gap-1 rounded-lg bg-sky-500 px-2.5 py-1 text-xs font-medium text-white transition hover:bg-sky-600 disabled:opacity-50"
              
                aria-label="新增引擎"
              >
                <Plus className="h-3.5 w-3.5" />
                新增引擎
              </button>
            </div>

            <div className="flex flex-wrap gap-1.5">
              {editableProviders.map((p) => (
                <button
                  key={p.id}
                  type="button"
                  onClick={() => selectProvider(p)}
                  className={`rounded-lg border px-2.5 py-1 text-xs font-medium transition ${
                    draft?.id === p.id
                      ? "border-sky-500 bg-sky-50 text-sky-700 dark:bg-sky-500/20 dark:text-sky-300"
                      : "border-slate-200 bg-white text-slate-600 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
                  } ${!p.enabled ? "opacity-50" : ""}`}
                
                  aria-label={p.name}
                >
                  {p.name}
                </button>
              ))}
            </div>

            {draft && configLoaded && (
              <div className="space-y-2.5 rounded-xl border border-slate-200/70 bg-white p-3 dark:border-slate-700 dark:bg-slate-900/80">
                {draft.kind === "openai_compatible" && (
                  <div className="flex flex-wrap items-center gap-1">
                    <span className="text-[10px] text-slate-400">快速填充：</span>
                    {LLM_PRESETS.map((preset) => (
                      <button
                        key={preset.name}
                        type="button"
                        onClick={() =>
                          setDraft({
                            ...draft,
                            name: preset.name,
                            baseUrl: preset.baseUrl,
                            model: preset.model,
                          })
                        }
                        className="rounded-md border border-slate-200 bg-slate-50 px-1.5 py-0.5 text-[10px] text-slate-600 transition hover:border-sky-300 hover:text-sky-600 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300"
                      
                        aria-label={`快速填充 ${preset.name}`}
                      >
                        {preset.name}
                      </button>
                    ))}
                  </div>
                )}

                <div className="grid grid-cols-2 gap-2">
                  <label className="space-y-1">
                    <span className="text-slate-500">名称</span>
                    <input
                      value={draft.name}
                      onChange={(e) =>
                        setDraft({ ...draft, name: e.target.value })
                      }
                      className="w-full rounded-lg border border-slate-200 bg-transparent px-2.5 py-1.5 outline-none focus:border-sky-400 dark:border-slate-700"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-500">协议类型</span>
                    <select
                      value={draft.kind}
                      onChange={(e) =>
                        setDraft({
                          ...draft,
                          kind: e.target.value as ProviderKind,
                        })
                      }
                      className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-900"
                    >
                      <option value="openai_compatible">
                        OpenAI 兼容 (LLM 流式)
                      </option>
                      <option value="deepl">DeepL REST API</option>
                    </select>
                  </label>
                </div>

                <label className="block space-y-1">
                  <span className="text-slate-500">Base URL</span>
                  <input
                    value={draft.baseUrl}
                    onChange={(e) =>
                      setDraft({ ...draft, baseUrl: e.target.value })
                    }
                    placeholder="https://api.openai.com/v1"
                    className="w-full rounded-lg border border-slate-200 bg-transparent px-2.5 py-1.5 font-mono text-[11px] outline-none focus:border-sky-400 dark:border-slate-700"
                  />
                </label>

                <div className="grid grid-cols-2 gap-2">
                  <label className="space-y-1">
                    <div className="flex items-center justify-between gap-1">
                      <span className="text-slate-500">API Key</span>
                      {draft.hasApiKey && !draft.apiKey && (
                        <span className="inline-flex items-center gap-1 text-[10px] text-emerald-600 dark:text-emerald-400">
                          已加密保存
                          <button
                            type="button"
                            onClick={() =>
                              setDraft({ ...draft, apiKey: "", hasApiKey: false })
                            }
                            className="text-slate-400 underline hover:text-rose-500"
                          
                            aria-label="清除已保存的 API Key"
                          >
                            清除
                          </button>
                        </span>
                      )}
                    </div>
                    <div className="relative flex items-center">
                      <input
                        type={showApiKey ? "text" : "password"}
                        value={draft.apiKey}
                        onChange={(e) =>
                          setDraft({ ...draft, apiKey: e.target.value })
                        }
                        placeholder={
                          draft.hasApiKey
                            ? "已加密保存（留空保持不变）"
                            : "sk-... (本地模型可留空)"
                        }
                        className="w-full rounded-lg border border-slate-200 bg-transparent py-1.5 pr-7 pl-2.5 font-mono text-[11px] outline-none focus:border-sky-400 dark:border-slate-700"
                      />
                      <button
                        type="button"
                        onClick={() => setShowApiKey((v) => !v)}
                        title={showApiKey ? "隐藏 API Key" : "显示 API Key"}
                        className="absolute right-1.5 rounded p-0.5 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
                      
                        aria-label={showApiKey ? "隐藏 API Key" : "显示 API Key"}
                      >
                        {showApiKey ? (
                          <EyeOff className="h-3.5 w-3.5" />
                        ) : (
                          <Eye className="h-3.5 w-3.5" />
                        )}
                      </button>
                    </div>
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-500">Model</span>
                    <input
                      value={draft.model}
                      onChange={(e) =>
                        setDraft({ ...draft, model: e.target.value })
                      }
                      placeholder="gpt-4o-mini / deepseek-chat"
                      className="w-full rounded-lg border border-slate-200 bg-transparent px-2.5 py-1.5 font-mono text-[11px] outline-none focus:border-sky-400 dark:border-slate-700"
                    />
                  </label>
                </div>

                {draft.kind === "openai_compatible" && (
                  <label className="block space-y-1">
                    <span className="text-slate-500">System Prompt</span>
                    <textarea
                      rows={2}
                      value={draft.systemPrompt ?? ""}
                      onChange={(e) =>
                        setDraft({ ...draft, systemPrompt: e.target.value })
                      }
                      className="w-full resize-none rounded-lg border border-slate-200 bg-transparent px-2.5 py-1.5 outline-none focus:border-sky-400 dark:border-slate-700"
                    />
                  </label>
                )}

                <label className="flex items-center gap-2 text-slate-600 dark:text-slate-300">
                  <input
                    type="checkbox"
                    checked={draft.enabled}
                    onChange={(e) =>
                      setDraft({ ...draft, enabled: e.target.checked })
                    }
                    className="rounded accent-sky-500"
                  />
                  在主界面引擎下拉列表中启用
                </label>

                {testResult && (
                  <div
                    className={`rounded-lg border px-2.5 py-1.5 text-[11px] ${
                      testResult.ok
                        ? "border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-900/60 dark:bg-emerald-950/40 dark:text-emerald-300"
                        : "border-rose-200 bg-rose-50 text-rose-600 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300"
                    }`}
                  >
                    {testResult.message}
                  </div>
                )}

                <div className="flex items-center justify-between pt-1">
                  <button
                    type="button"
                    disabled={editableProviders.length <= 1}
                    onClick={() => void handleDeleteProvider()}
                    className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-rose-500 transition hover:bg-rose-50 disabled:opacity-35 dark:hover:bg-rose-950/40"
                  
                    aria-label="删除当前引擎"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                    删除
                  </button>

                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      disabled={testing}
                      onClick={() => void handleTestConnection()}
                      className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 font-medium text-slate-700 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
                    
                      aria-label="测试连接"
                    >
                      {testing ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : (
                        <PlugZap className="h-3.5 w-3.5" />
                      )}
                      测试连接
                    </button>

                    <button
                      type="button"
                      onClick={() => void handleSaveProvider()}
                      className="inline-flex items-center gap-1.5 rounded-lg bg-gradient-to-r from-sky-500 to-teal-500 px-3 py-1.5 font-medium text-white shadow-xs transition hover:opacity-95"
                    
                      aria-label={savedTip ? "已保存" : "保存配置"}
                    >
                      <Save className="h-3.5 w-3.5" />
                      {savedTip ? "已保存" : "保存配置"}
                    </button>
                  </div>
                </div>
              </div>
            )}
          </section>
          <SyncSettingsCard />
          </>
        )}
      </div>
    </div>
  );
}
