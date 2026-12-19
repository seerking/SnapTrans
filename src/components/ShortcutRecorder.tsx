import { useEffect, useRef, useState } from "react";
import { formatIpcError } from "../utils/format";
import { Keyboard, X } from "lucide-react";
import { resumeShortcuts, suspendShortcuts } from "../services/tauri";

interface ShortcutRecorderProps {
  label: string;
  value: string;
  onChange: (shortcut: string) => Promise<void> | void;
}

const MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "AltLeft",
  "AltRight",
  "ShiftLeft",
  "ShiftRight",
  "MetaLeft",
  "MetaRight",
]);

function mapCodeToTauriKey(code: string): string | null {
  if (code.startsWith("Key") && code.length === 4) {
    return code.slice(3).toUpperCase();
  }
  if (code.startsWith("Digit") && code.length === 6) {
    return code.slice(5);
  }
  if (/^F([1-9]|1[0-2])$/.test(code)) {
    return code;
  }

  const specialMap: Record<string, string> = {
    Space: "Space",
    Tab: "Tab",
    Enter: "Enter",
    Backquote: "Backquote",
    Minus: "Minus",
    Equal: "Equal",
    BracketLeft: "BracketLeft",
    BracketRight: "BracketRight",
    Backslash: "Backslash",
    Semicolon: "Semicolon",
    Quote: "Quote",
    Comma: "Comma",
    Period: "Period",
    Slash: "Slash",
    ArrowUp: "Up",
    ArrowDown: "Down",
    ArrowLeft: "Left",
    ArrowRight: "Right",
    Insert: "Insert",
    Delete: "Delete",
    Home: "Home",
    End: "End",
    PageUp: "PageUp",
    PageDown: "PageDown",
  };

  return specialMap[code] ?? null;
}

let activeRecorderCount = 0;

async function acquireSuspend(): Promise<void> {
  activeRecorderCount += 1;
  if (activeRecorderCount === 1) {
    await suspendShortcuts().catch(() => {});
  }
}

async function releaseSuspend(shouldResume: boolean): Promise<void> {
  activeRecorderCount = Math.max(0, activeRecorderCount - 1);
  if (activeRecorderCount === 0 && shouldResume) {
    await resumeShortcuts().catch(() => {});
  }
}

export function ShortcutRecorder({
  label,
  value,
  onChange,
}: ShortcutRecorderProps) {
  const [recording, setRecording] = useState(false);
  const [preview, setPreview] = useState("");
  const [error, setError] = useState<string | null>(null);
  const btnRef = useRef<HTMLButtonElement | null>(null);
  const recordingRef = useRef(false);
  const mountedRef = useRef(true);
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;

  const stopRecording = async (shouldResume: boolean) => {
    if (!recordingRef.current) return;
    recordingRef.current = false;
    setRecording(false);
    setPreview("");
    await releaseSuspend(shouldResume);
  };

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (recordingRef.current) {
        recordingRef.current = false;
        void releaseSuspend(true);
      }
    };
  }, []);

  useEffect(() => {
    if (!recording) return;

    const handleKeyDown = async (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();

      if (e.code === "Escape") {
        setError(null);
        await stopRecording(true);
        return;
      }

      if (
        e.code === "Backspace" &&
        !e.ctrlKey &&
        !e.altKey &&
        !e.shiftKey &&
        !e.metaKey
      ) {
        setError(null);
        try {
          const unchanged = value === "";
          await onChangeRef.current("");
          await stopRecording(unchanged);
        } catch (err) {
          setError(formatIpcError(err));
          await stopRecording(true);
        }
        return;
      }

      const mods: string[] = [];
      if (e.ctrlKey) mods.push("Ctrl");
      if (e.altKey) mods.push("Alt");
      if (e.shiftKey) mods.push("Shift");
      if (e.metaKey) mods.push("Super");

      if (MODIFIER_CODES.has(e.code)) {
        setPreview(mods.join("+") + "+...");
        return;
      }

      const mainKey = mapCodeToTauriKey(e.code);
      if (!mainKey) {
        setError("不支持该按键");
        return;
      }

      // Require at least one modifier (except F1-F12) to avoid hijacking normal typing
      if (mods.length === 0 && !/^F\d+$/.test(mainKey)) {
        setError("请配合 Ctrl / Alt / Shift 使用");
        return;
      }

      const combo = [...mods, mainKey].join("+");
      setError(null);
      try {
        const unchanged = combo === value;
        await onChangeRef.current(combo);
        await stopRecording(unchanged);
      } catch (err) {
        setError(formatIpcError(err));
        await stopRecording(true);
      }
    };

    window.addEventListener("keydown", handleKeyDown, true);
    return () => window.removeEventListener("keydown", handleKeyDown, true);
  }, [recording, value]);

  const startRecording = async () => {
    if (recordingRef.current) return;
    setError(null);
    recordingRef.current = true;
    await acquireSuspend();
    if (!mountedRef.current || !recordingRef.current) {
      return;
    }
    setRecording(true);
    btnRef.current?.focus();
  };

  return (
    <div className="space-y-1">
      <span className="text-slate-500 dark:text-slate-400">{label}</span>
      <div className="relative flex items-center">
        <button
          ref={btnRef}
          type="button"
          onClick={() => {
            if (recording) {
              void stopRecording(true);
            } else {
              void startRecording();
            }
          }}
          onBlur={() => {
            if (recordingRef.current) {
              void stopRecording(true);
            }
          }}
          className={`flex w-full items-center justify-between gap-1.5 rounded-lg border px-2 py-1.5 font-mono text-[11px] transition outline-none ${
            recording
              ? "border-sky-500 bg-sky-50 text-sky-700 ring-2 ring-sky-500/20 dark:bg-sky-500/15 dark:text-sky-300"
              : "border-slate-200 bg-white text-slate-700 hover:border-sky-300 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
          }`}
          title="点击后直接按下键盘组合键，Esc 取消，Backspace 清空"
        
          aria-label={`${label}快捷键，点击后直接按下键盘组合键，Esc 取消，Backspace 清空`}
        >
          <span className="truncate">
            {recording ? preview || "请按下快捷键..." : value || "未绑定"}
          </span>
          <Keyboard className="h-3.5 w-3.5 shrink-0 opacity-60" />
        </button>

        {!recording && value && (
          <button
            type="button"
            onClick={async (e) => {
              e.stopPropagation();
              setError(null);
              try {
                await onChangeRef.current("");
              } catch (err) {
                setError(formatIpcError(err));
              }
            }}
            title="清除快捷键"
            className="ml-1 rounded p-1 text-slate-400 hover:bg-slate-200/70 hover:text-slate-600 dark:hover:bg-slate-700"
          
            aria-label="清除快捷键"
          >
            <X className="h-3 w-3" />
          </button>
        )}
      </div>
      {error && <p className="text-[10px] text-rose-500">{error}</p>}
    </div>
  );
}
