import { useEffect } from "react";
import { TranslatorCard } from "./components/TranslatorCard";
import { SettingsPanel } from "./components/SettingsPanel";
import { useAppStore } from "./store/useAppStore";
import {
  hideCurrentWindow,
  subscribeConfigUpdated,
  subscribeIncomingText,
  subscribeLocalLlmProgress,
  subscribeLocalLlmStatus,
  subscribeOpenSettings,
  subscribeRapidOcrProgress,
  subscribeRapidOcrStatus,
  subscribeSystemError,
  subscribeTranslateChunks,
  subscribeUpdateProgress,
} from "./services/tauri";

export default function App() {
  const activeView = useAppStore((s) => s.activeView);
  const themeMode = useAppStore((s) => s.config.themeMode ?? "system");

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
    <div className="h-screen w-screen p-1.5">
      {activeView === "settings" ? <SettingsPanel /> : <TranslatorCard />}
    </div>
  );
}
