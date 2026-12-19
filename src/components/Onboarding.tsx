import { useEffect, useRef, useState } from "react";
import {
  Cloud,
  Cpu,
  Keyboard,
  MousePointerClick,
  Sparkles,
  X,
} from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import type { EngineChoice } from "../utils/onboarding";

const CHOICES: Array<{
  id: EngineChoice;
  icon: typeof Cpu;
  title: string;
  desc: string;
}> = [
  {
    id: "offline",
    icon: Cpu,
    title: "离线翻译（推荐）",
    desc: "混元本地模型，免费、断网可用，文本不出本机；首次需下载约 1.1 GB 模型。",
  },
  {
    id: "cloud",
    icon: Cloud,
    title: "云端 API",
    desc: "OpenAI 兼容 / DeepL 等大模型，质量更高；需自备 API Key，文本会发送到服务商。",
  },
  {
    id: "shortcut_only",
    icon: Keyboard,
    title: "仅快捷键",
    desc: "不监听鼠标划词，零常驻开销；需要时按快捷键截图或划词翻译，引擎可稍后在设置里选。",
  },
];

/**
 * First-run guide: pick an engine, learn the shortcuts, done.
 * Shown once for fresh installs only (see utils/onboarding.ts);
 * finishing or skipping records completion in localStorage.
 */
export function Onboarding({ onClose }: { onClose: () => void }) {
  const config = useAppStore((s) => s.config);
  const updateConfig = useAppStore((s) => s.updateConfig);
  const setActiveProvider = useAppStore((s) => s.setActiveProvider);
  const setActiveView = useAppStore((s) => s.setActiveView);
  const [step, setStep] = useState(0);
  const [choice, setChoice] = useState<EngineChoice>("offline");
  const [applying, setApplying] = useState(false);
  const primaryRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    primaryRef.current?.focus();
  }, [step]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [onClose]);

  const applyChoice = async () => {
    setApplying(true);
    try {
      if (choice === "offline") {
        await setActiveProvider("hunyuan-local", false);
      } else if (choice === "cloud") {
        await setActiveProvider("openai-default", false);
      } else {
        await updateConfig({
          selectionMode: "shortcut_only",
          mouseSelectionTranslate: false,
        });
      }
    } catch {
      // Config save failures surface again in Settings; don't trap the user here.
    } finally {
      setApplying(false);
    }
  };

  const finish = (goSettings: boolean) => {
    onClose();
    if (goSettings) {
      setActiveView("settings", choice === "cloud" ? "providers" : "offline");
    }
  };

  const shortcuts = [
    { label: "截图 OCR 翻译", keys: config.shortcuts.screenshot },
    { label: "划词翻译", keys: config.shortcuts.selection },
    { label: "呼出 / 隐藏窗口", keys: config.shortcuts.toggleWindow },
    { label: "窗口内翻译", keys: "Ctrl+Enter" },
    { label: "粘贴图片提字", keys: "Ctrl+V" },
  ];

  return (
    <div className="absolute inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-4 backdrop-blur-[2px]">
      <div
        role="dialog"
        aria-modal="true"
        aria-label="首次启动引导"
        className="max-h-full w-full max-w-sm overflow-y-auto rounded-2xl border border-slate-200 bg-white p-4 shadow-2xl dark:border-slate-700 dark:bg-slate-900"
      >
        <div className="mb-3 flex items-start justify-between gap-2">
          <div>
            <h2 className="text-sm font-semibold text-slate-800 dark:text-slate-100">
              欢迎使用 SnapTrans · 秒译
            </h2>
            <p className="mt-0.5 text-[11px] text-slate-500 dark:text-slate-400">
              第 {step + 1} / 3 步
              {step === 0 && " · 选择翻译引擎"}
              {step === 1 && " · 记住这几个快捷键"}
              {step === 2 && " · 准备就绪"}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="跳过引导"
            title="跳过引导"
            className="rounded-lg p-1 text-slate-400 transition hover:bg-slate-100 hover:text-slate-600 dark:hover:bg-slate-800 dark:hover:text-slate-200"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {step === 0 && (
          <div className="space-y-1.5" role="radiogroup" aria-label="选择翻译引擎">
            {CHOICES.map((item) => {
              const Icon = item.icon;
              const active = choice === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  aria-label={item.title}
                  onClick={() => setChoice(item.id)}
                  className={`flex w-full items-start gap-2.5 rounded-xl border px-3 py-2.5 text-left transition ${
                    active
                      ? "border-sky-500 bg-sky-50 dark:bg-sky-500/15"
                      : "border-slate-200 hover:border-sky-300 dark:border-slate-700 dark:hover:border-sky-600"
                  }`}
                >
                  <Icon
                    className={`mt-0.5 h-4 w-4 shrink-0 ${
                      active ? "text-sky-600 dark:text-sky-400" : "text-slate-400"
                    }`}
                  />
                  <span>
                    <span className="block text-xs font-medium text-slate-800 dark:text-slate-100">
                      {item.title}
                    </span>
                    <span className="mt-0.5 block text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
                      {item.desc}
                    </span>
                  </span>
                </button>
              );
            })}
          </div>
        )}

        {step === 1 && (
          <div className="space-y-1.5">
            {shortcuts.map((item) => (
              <div
                key={item.label}
                className="flex items-center justify-between rounded-lg bg-slate-50 px-3 py-2 dark:bg-slate-800/60"
              >
                <span className="text-xs text-slate-600 dark:text-slate-300">
                  {item.label}
                </span>
                <kbd className="rounded-md border border-slate-200 bg-white px-1.5 py-0.5 font-mono text-[11px] font-medium text-slate-700 dark:border-slate-600 dark:bg-slate-900 dark:text-slate-200">
                  {item.keys || "未绑定"}
                </kbd>
              </div>
            ))}
            <p className="flex items-start gap-1.5 pt-1 text-[11px] leading-relaxed text-slate-500 dark:text-slate-400">
              <MousePointerClick className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              {choice === "shortcut_only"
                ? "已选仅快捷键：鼠标划词不会弹窗，用上面的快捷键触发即可；随时可在设置里改回迷你工具条模式。"
                : "在任意应用里划选文字，松手后迷你工具条贴选区弹出，点「翻译」或「复制」即可；解释、润色、总结、朗读可在设置里开关。"}
            </p>
          </div>
        )}

        {step === 2 && (
          <div className="space-y-2 text-xs leading-relaxed text-slate-600 dark:text-slate-300">
            <p className="flex items-start gap-1.5">
              <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0 text-sky-500" />
              {choice === "offline" &&
                "离线引擎已选好。还差一步：到设置里一键下载混元模型（约 1.1 GB），之后即可完全离线翻译。"}
              {choice === "cloud" &&
                "云端引擎已选好。还差一步：到设置里填入你的 API Key，即可开始翻译。"}
              {choice === "shortcut_only" &&
                "已设为仅快捷键触发。翻译引擎默认是离线混元，可在设置里下载模型或改用云端 API。"}
            </p>
            <p className="text-[11px] text-slate-500 dark:text-slate-400">
              相同文本再次翻译会直接命中本地缓存，不重复请求；点译文旁的「重新翻译」可强制刷新。
            </p>
          </div>
        )}

        <div className="mt-4 flex items-center justify-between gap-2">
          <button
            type="button"
            onClick={onClose}
            aria-label="跳过引导"
            className="rounded-lg px-2 py-1.5 text-xs text-slate-500 transition hover:bg-slate-100 dark:text-slate-400 dark:hover:bg-slate-800"
          >
            跳过
          </button>
          <div className="flex items-center gap-1.5">
            {step > 0 && (
              <button
                type="button"
                onClick={() => setStep(step - 1)}
                aria-label="上一步"
                className="rounded-lg border border-slate-200 px-3 py-1.5 text-xs font-medium text-slate-600 transition hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                上一步
              </button>
            )}
            {step < 2 ? (
              <button
                ref={primaryRef}
                type="button"
                disabled={applying}
                aria-label={step === 0 ? "下一步：快捷键说明" : "下一步：完成"}
                onClick={() => {
                  void (async () => {
                    if (step === 0) await applyChoice();
                    setStep(step + 1);
                  })();
                }}
                className="rounded-lg bg-gradient-to-r from-sky-500 to-teal-500 px-3.5 py-1.5 text-xs font-medium text-white shadow-xs transition hover:opacity-95 disabled:opacity-50"
              >
                下一步
              </button>
            ) : (
              <>
                {choice !== "shortcut_only" && (
                  <button
                    type="button"
                    aria-label={
                      choice === "offline" ? "去下载离线模型" : "去填写 API Key"
                    }
                    onClick={() => finish(true)}
                    className="rounded-lg border border-sky-200 px-3 py-1.5 text-xs font-medium text-sky-700 transition hover:bg-sky-50 dark:border-sky-800 dark:text-sky-300 dark:hover:bg-sky-950/40"
                  >
                    {choice === "offline" ? "去下载模型" : "去填 API Key"}
                  </button>
                )}
                <button
                  ref={primaryRef}
                  type="button"
                  aria-label="开始使用"
                  onClick={() => finish(false)}
                  className="rounded-lg bg-gradient-to-r from-sky-500 to-teal-500 px-3.5 py-1.5 text-xs font-medium text-white shadow-xs transition hover:opacity-95"
                >
                  开始使用
                </button>
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
