import { useEffect, useRef, useState } from "react";
import { TranslatorCard } from "./components/TranslatorCard";
import { SettingsPanel } from "./components/SettingsPanel";
import { Onboarding } from "./components/Onboarding";
import {
  isOnboardingCompleted,
  markOnboardingCompleted,
  shouldShowOnboarding,
} from "./utils/onboarding";
import { recordPerf } from "./utils/perf";
import { useAppStore } from "./store/useAppStore";
import {
  hideCurrentWindow,
  subscribeConfigUpdated,
  subscribeIncomingAction,
  subscribeIncomingText,
  subscribeLocalLlmProgress,
  subscribeLocalLlmStatus,
  subscribeOcrExtracted,
  subscribeOpenSettings,
  subscribeRapidOcrProgress,
  subscribeRapidOcrStatus,
  subscribeSpeakText,
  subscribeSystemError,
  subscribeTranslateChunks,
  subscribeUpdateProgress,
} from "./services/tauri";

function guessSpeechLangQuick(text: string): string {
  if (/[\u3040-\u30ff]/.test(text)) return "ja-JP";
  if (/[\uac00-\ud7af]/.test(text)) return "ko-KR";
  if (/[\u4e00-\u9fff]/.test(text)) return "zh-CN";
  return "en-US";
}

export default function App() {
  const activeView = useAppStore((s) => s.activeView);
  const themeMode = useAppStore((s) => s.config.themeMode ?? "system");
  const configLoaded = useAppStore((s) => s.configLoaded);
  const [onboardingOpen, setOnboardingOpen] = useState(false);
  const onboardingDecidedRef = useRef(false);

  // First-run guide: decide once, after real config + history are in.
  // Returning users (existing config/history) never see it; the
  // completion flag is recorded either way so it stays one-time.
  useEffect(() => {
    if (!configLoaded || onboardingDecidedRef.current) return;
    onboardingDecidedRef.current = true;
    const st = useAppStore.getState();
    if (
      shouldShowOnboarding(
        isOnboardingCompleted(),
        st.config,
        st.history.length
      )
    ) {
      setOnboardingOpen(true);
    } else {
      markOnboardingCompleted();
    }
    // WebView navigation start -> config loaded + first paint ready.
    recordPerf("frontend_ready", performance.now());
  }, [configLoaded]);

  useEffect(() => {
    const root = document.documentElement;
    const mq =
      typeof window !== "undefined" && window.matchMedia
        ? window.matchMedia("(prefers-color-scheme: dark)")
        : null;

    const applyTheme = () => {
      const isDark =
        themeMode === "dark" || (themeMode === "system" && Boolean(mq?.matches));
      root.classList.toggle("dark", isDark);
      root.style.colorScheme = isDark ? "dark" : "light";
    };

    applyTheme();
    if (themeMode === "system" && mq) {
      mq.addEventListener("change", applyTheme);
      return () => mq.removeEventListener("change", applyTheme);
    }
  }, [themeMode]);

  useEffect(() => {
    const store = useAppStore.getState();
    void store.init();

    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    const register = (promise: Promise<() => void>) => {
      void promise
        .then((fn) => {
          if (cancelled) {
            fn();
          } else {
            unlisteners.push(fn);
          }
        })
        .catch(() => {});
    };

    register(subscribeTranslateChunks((ev) => useAppStore.getState().handleChunkEvent(ev)));
    register(
      subscribeIncomingText((text) => {
        const st = useAppStore.getState();
        st.setActiveView("translator");
        void st.translate(text, true);
      })
    );
    register(
      subscribeOcrExtracted((ev) => {
        useAppStore
          .getState()
          .applyExtractedText(ev.text, ev.copied, ev.copyError ?? null);
      })
    );
    register(
      subscribeIncomingAction((ev) => {
        const st = useAppStore.getState();
        st.setActiveView("translator");
        void st.runQuickAction(ev.text, ev.action);
      })
    );
    register(
      subscribeSpeakText((text) => {
        if (typeof window === "undefined" || !("speechSynthesis" in window)) return;
        const trimmed = text.trim();
        if (!trimmed) return;
        window.speechSynthesis.cancel();
        const utter = new SpeechSynthesisUtterance(trimmed);
        utter.lang = guessSpeechLangQuick(trimmed);
        window.speechSynthesis.speak(utter);
      })
    );
    register(subscribeOpenSettings(() => useAppStore.getState().setActiveView("settings")));
    register(subscribeConfigUpdated((cfg) => useAppStore.getState().syncConfig(cfg)));
    register(subscribeUpdateProgress((ev) => useAppStore.getState().setUpdateProgress(ev)));
    register(subscribeSystemError((msg) => useAppStore.getState().setErrorMessage(msg)));
    register(subscribeLocalLlmProgress((ev) => useAppStore.getState().setLocalLlmProgress(ev)));
    register(subscribeLocalLlmStatus((st) => useAppStore.getState().setLocalLlmStatus(st)));
    register(subscribeRapidOcrProgress((ev) => useAppStore.getState().setRapidOcrProgress(ev)));
    register(subscribeRapidOcrStatus((st) => useAppStore.getState().setRapidOcrStatus(st)));

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        const st = useAppStore.getState();
        if (st.historyOpen) {
          st.setHistoryOpen(false);
        } else if (st.activeView === "settings") {
          st.setActiveView("translator");
        } else {
          void hideCurrentWindow();
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);

    return () => {
      cancelled = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
      window.removeEventListener("keydown", onKeyDown);
    };
  }, []);

  return (
    <div className="relative h-screen w-screen p-1.5">
      {activeView === "settings" ? <SettingsPanel /> : <TranslatorCard />}
      {onboardingOpen && (
        <Onboarding
          onClose={() => {
            markOnboardingCompleted();
            setOnboardingOpen(false);
          }}
        />
      )}
    </div>
  );
}
