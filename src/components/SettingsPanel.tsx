import { useState } from "react";
import {
  ArrowLeft,
  Download,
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
import { testProviderConnection } from "../services/tauri";
import { ShortcutRecorder } from "./ShortcutRecorder";
import { LocalHunyuanCard } from "./LocalHunyuanCard";
import { RapidOcrCard } from "./RapidOcrCard";

type SettingsTab = "offline" | "shortcuts" | "providers";

function formatBytes(bytes?: number): string {
  if (!bytes) return "";
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function SettingsPanel() {
  const {
    config,
    updateInfo,
    checkingUpdate,
    updateProgress,
    updateError,
    setActiveView,
    updateConfig,
    upsertProvider,
    removeProvider,
    checkForUpdates,
    installUpdate,
  } = useAppStore();

  const [activeTab, setActiveTab] = useState<SettingsTab>("offline");

  const editableProviders = config.providers.filter(
    (p) => p.kind !== "local_hunyuan"
  );

  const [selectedId, setSelectedId] = useState<string>(
    editableProviders[0]?.id ?? ""
  );
  const current = editableProviders.find((p) => p.id === selectedId);

  const [draft, setDraft] = useState<ProviderConfig | null>(current ?? null);
  const [savedTip, setSavedTip] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<{
    ok: boolean;
    message: string;
  } | null>(null);

  const selectProvider = (provider: ProviderConfig) => {
    setSelectedId(provider.id);
    setDraft({ ...provider });
    setTestResult(null);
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
        message: err instanceof Error ? err.message : String(err),
      });
    }
  };

  const handleSaveProvider = async () => {
    if (!draft) return;
    try {
      await upsertProvider(draft);
      setSavedTip(true);
      window.setTimeout(() => setSavedTip(false), 1500);
    } catch (err) {
      setTestResult({
        ok: false,
        message: err instanceof Error ? err.message : String(err),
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
        message: err instanceof Error ? err.message : String(err),
      });
    } finally {
      setTesting(false);
    }
  };

  const currentSelectionMode: SelectionMode = !config.mouseSelectionTranslate
    ? "shortcut_only"
    : config.selectionMode ?? "badge";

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
            onClick={() => setActiveTab(tab.id)}
            className={`rounded-lg py-1.5 font-medium transition ${
              activeTab === tab.id
                ? "bg-white text-sky-600 shadow-xs dark:bg-slate-800 dark:text-sky-400"
                : "text-slate-500 hover:text-slate-800 dark:text-slate-400 dark:hover:text-slate-200"
            }`}
          >
            {tab.label}
          </button>
        ))}
      </nav>

      <div className="flex-1 space-y-3.5 overflow-y-auto p-3.5 text-xs">
        <div className={activeTab === "offline" ? "space-y-3.5" : "hidden"}>
          <RapidOcrCard />
          <LocalHunyuanCard />

          <section className="space-y-2.5 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3 dark:border-slate-800 dark:bg-slate-800/40">
            <div className="flex items-center justify-between">
              <div>
                <h2 className="font-semibold text-slate-700 dark:text-slate-200">
                  在线更新
                </h2>
                <p className="text-[11px] text-slate-500 dark:text-slate-400">
                  当前版本：v{updateInfo?.currentVersion ?? "0.6.1"}
                  {updateInfo && !updateInfo.hasUpdate && "（已是最新）"}
                </p>
              </div>

              <button
                type="button"
                disabled={checkingUpdate || !!updateProgress}
                onClick={() => void checkForUpdates(false)}
                className="inline-flex items-center gap-1.5 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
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
                      ? `(${formatBytes(updateInfo.assetSize)})`
                      : ""}
                  </span>
                  {updateInfo.downloadUrl && (
                    <button
                      type="button"
                      disabled={!!updateProgress}
                      onClick={() => void installUpdate()}
                      className="inline-flex items-center gap-1 rounded-lg bg-gradient-to-r from-sky-500 to-teal-500 px-2.5 py-1 text-xs font-medium text-white shadow-xs transition hover:opacity-95 disabled:opacity-50"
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

            {/* 3-mode selection trigger */}
            <div className="space-y-1.5 border-t border-slate-200/70 pt-2.5 dark:border-slate-700/60">
              <span className="font-medium text-slate-700 dark:text-slate-200">
                鼠标划词触发方式（自动排除终端与资源管理器）
              </span>
              <div className="grid grid-cols-3 gap-1.5">
                {(
                  [
                    { id: "badge", label: "小图标浮标 (推荐)" },
                    { id: "auto", label: "松手直接弹窗" },
                    { id: "shortcut_only", label: "仅快捷键触发" },
                  ] as const
                ).map((item) => (
                  <button
                    key={item.id}
                    type="button"
                    onClick={() =>
                      void updateConfig({
                        selectionMode: item.id,
                        mouseSelectionTranslate: item.id !== "shortcut_only",
                      })
                    }
                    className={`rounded-lg border px-2 py-1.5 text-[11px] font-medium transition ${
                      currentSelectionMode === item.id
                        ? "border-sky-500 bg-sky-50 text-sky-700 dark:bg-sky-500/20 dark:text-sky-300"
                        : "border-slate-200 bg-white text-slate-600 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
                    }`}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
            </div>

            <div className="space-y-2 border-t border-slate-200/70 pt-2.5 dark:border-slate-700/60">
              <label className="flex items-center gap-2 text-slate-600 dark:text-slate-300">
                <input
                  type="checkbox"
                  checked={config.launchAtStartup}
                  onChange={(e) =>
                    void updateConfig({ launchAtStartup: e.target.checked })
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
                    void updateConfig({ clipboardWatch: e.target.checked })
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
                    void updateConfig({ autoHideOnBlur: e.target.checked })
                  }
                  className="rounded accent-sky-500"
                />
                失焦自动隐藏（未置顶时，设置页内自动暂停隐藏）
              </label>
            </div>
          </section>
        )}

        {activeTab === "providers" && (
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
                onClick={handleAddProvider}
                className="inline-flex items-center gap-1 rounded-lg bg-sky-500 px-2.5 py-1 text-xs font-medium text-white transition hover:bg-sky-600"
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
                  }`}
                >
                  {p.name}
                </button>
              ))}
            </div>

            {draft && (
              <div className="space-y-2.5 rounded-xl border border-slate-200/70 bg-white p-3 dark:border-slate-700 dark:bg-slate-900/80">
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
                    <span className="text-slate-500">API Key</span>
                    <input
                      type="password"
                      value={draft.apiKey}
                      onChange={(e) =>
                        setDraft({ ...draft, apiKey: e.target.value })
                      }
                      placeholder="sk-..."
                      className="w-full rounded-lg border border-slate-200 bg-transparent px-2.5 py-1.5 font-mono text-[11px] outline-none focus:border-sky-400 dark:border-slate-700"
                    />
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
                    onClick={() => {
                      void removeProvider(draft.id);
                      const fallback = editableProviders.find(
                        (p) => p.id !== draft.id
                      );
                      setDraft(fallback ?? null);
                      setSelectedId(fallback?.id ?? "");
                      setTestResult(null);
                    }}
                    className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-rose-500 transition hover:bg-rose-50 disabled:opacity-35 dark:hover:bg-rose-950/40"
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
                    >
                      <Save className="h-3.5 w-3.5" />
                      {savedTip ? "已保存" : "保存配置"}
                    </button>
                  </div>
                </div>
              </div>
            )}
          </section>
        )}
      </div>
    </div>
  );
}
