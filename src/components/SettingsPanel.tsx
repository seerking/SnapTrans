import { useState } from "react";
import { ArrowLeft, Plus, Save, Trash2 } from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import type { ProviderConfig, ProviderKind } from "../types/translator";

export function SettingsPanel() {
  const { config, setActiveView, updateConfig, upsertProvider, removeProvider } =
    useAppStore();

  const [selectedId, setSelectedId] = useState<string>(
    config.providers[0]?.id ?? ""
  );
  const current = config.providers.find((p) => p.id === selectedId);

  const [draft, setDraft] = useState<ProviderConfig | null>(current ?? null);
  const [savedTip, setSavedTip] = useState(false);

  const selectProvider = (provider: ProviderConfig) => {
    setSelectedId(provider.id);
    setDraft({ ...provider });
  };

  const handleAddProvider = () => {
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
    void upsertProvider(created);
    selectProvider(created);
  };

  const handleSaveProvider = async () => {
    if (!draft) return;
    await upsertProvider(draft);
    setSavedTip(true);
    window.setTimeout(() => setSavedTip(false), 1500);
  };

  return (
    <div className="flex h-full flex-col overflow-hidden rounded-2xl border border-slate-200/80 bg-white/95 shadow-2xl backdrop-blur-xl dark:border-slate-700/70 dark:bg-slate-900/95">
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
          返回翻译窗
        </button>
        <span className="text-sm font-semibold text-slate-800 dark:text-slate-100">
          设置 · 翻译引擎与快捷键
        </span>
        <div className="w-16" />
      </header>

      <div className="flex-1 space-y-4 overflow-y-auto p-4 text-xs">
        {/* General toggles */}
        <section className="space-y-2 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3 dark:border-slate-800 dark:bg-slate-800/40">
          <h2 className="font-semibold text-slate-700 dark:text-slate-200">
            常规与快捷键
          </h2>

          <div className="grid grid-cols-3 gap-2">
            <label className="space-y-1">
              <span className="text-slate-500">截图 OCR</span>
              <input
                value={config.shortcuts.screenshot}
                onChange={(e) =>
                  void updateConfig({
                    shortcuts: { ...config.shortcuts, screenshot: e.target.value },
                  })
                }
                className="w-full rounded-lg border border-slate-200 bg-white px-2 py-1 text-xs dark:border-slate-700 dark:bg-slate-900"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-500">划词翻译</span>
              <input
                value={config.shortcuts.selection}
                onChange={(e) =>
                  void updateConfig({
                    shortcuts: { ...config.shortcuts, selection: e.target.value },
                  })
                }
                className="w-full rounded-lg border border-slate-200 bg-white px-2 py-1 text-xs dark:border-slate-700 dark:bg-slate-900"
              />
            </label>
            <label className="space-y-1">
              <span className="text-slate-500">呼出窗口</span>
              <input
                value={config.shortcuts.toggleWindow}
                onChange={(e) =>
                  void updateConfig({
                    shortcuts: {
                      ...config.shortcuts,
                      toggleWindow: e.target.value,
                    },
                  })
                }
                className="w-full rounded-lg border border-slate-200 bg-white px-2 py-1 text-xs dark:border-slate-700 dark:bg-slate-900"
              />
            </label>
          </div>

          <div className="flex flex-wrap gap-4 pt-1">
            <label className="inline-flex items-center gap-2 text-slate-600 dark:text-slate-300">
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
            <label className="inline-flex items-center gap-2 text-slate-600 dark:text-slate-300">
              <input
                type="checkbox"
                checked={config.autoHideOnBlur}
                onChange={(e) =>
                  void updateConfig({ autoHideOnBlur: e.target.checked })
                }
                className="rounded accent-sky-500"
              />
              失焦自动隐藏（未置顶时）
            </label>
          </div>
        </section>

        {/* Providers */}
        <section className="space-y-2.5 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3 dark:border-slate-800 dark:bg-slate-800/40">
          <div className="flex items-center justify-between">
            <h2 className="font-semibold text-slate-700 dark:text-slate-200">
              翻译引擎 / 大模型 Provider
            </h2>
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
            {config.providers.map((p) => (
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
                    onChange={(e) => setDraft({ ...draft, name: e.target.value })}
                    className="w-full rounded-lg border border-slate-200 bg-transparent px-2.5 py-1.5 outline-none focus:border-sky-400 dark:border-slate-700"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-500">协议类型</span>
                  <select
                    value={draft.kind}
                    onChange={(e) =>
                      setDraft({ ...draft, kind: e.target.value as ProviderKind })
                    }
                    className="w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-900"
                  >
                    <option value="openai_compatible">OpenAI 兼容 (LLM 流式)</option>
                    <option value="deepl">DeepL REST API</option>
                  </select>
                </label>
              </div>

              <label className="block space-y-1">
                <span className="text-slate-500">Base URL</span>
                <input
                  value={draft.baseUrl}
                  onChange={(e) => setDraft({ ...draft, baseUrl: e.target.value })}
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
                    onChange={(e) => setDraft({ ...draft, apiKey: e.target.value })}
                    placeholder="sk-..."
                    className="w-full rounded-lg border border-slate-200 bg-transparent px-2.5 py-1.5 font-mono text-[11px] outline-none focus:border-sky-400 dark:border-slate-700"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-500">Model</span>
                  <input
                    value={draft.model}
                    onChange={(e) => setDraft({ ...draft, model: e.target.value })}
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

              <div className="flex items-center justify-between pt-1">
                <button
                  type="button"
                  disabled={config.providers.length <= 1}
                  onClick={() => {
                    void removeProvider(draft.id);
                    const fallback = config.providers.find(
                      (p) => p.id !== draft.id
                    );
                    setDraft(fallback ?? null);
                    setSelectedId(fallback?.id ?? "");
                  }}
                  className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-rose-500 transition hover:bg-rose-50 disabled:opacity-35 dark:hover:bg-rose-950/40"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  删除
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
          )}
        </section>
      </div>
    </div>
  );
}
