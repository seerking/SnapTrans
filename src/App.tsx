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
  const {
    activeView,
    setActiveView,
    init,
    syncConfig,
    handleChunkEvent,
    translate,
    setUpdateProgress,
    setErrorMessage,
    setLocalLlmProgress,
    setLocalLlmStatus,
    setRapidOcrProgress,
    setRapidOcrStatus,
  } = useAppStore();

  useEffect(() => {
    void init();

    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    const register = (promise: Promise<() => void>) => {
      void promise.then((fn) => {
        if (cancelled) {
          fn();
        } else {
          unlisteners.push(fn);
        }
      });
    };

    register(subscribeTranslateChunks(handleChunkEvent));
    register(
      subscribeIncomingText((text) => {
        useAppStore.getState().setActiveView("translator");
        void translate(text);
      })
    );
    register(subscribeOpenSettings(() => setActiveView("settings")));
    register(subscribeConfigUpdated(syncConfig));
    register(subscribeUpdateProgress(setUpdateProgress));
    register(subscribeSystemError(setErrorMessage));
    register(subscribeLocalLlmProgress(setLocalLlmProgress));
    register(subscribeLocalLlmStatus(setLocalLlmStatus));
    register(subscribeRapidOcrProgress(setRapidOcrProgress));
    register(subscribeRapidOcrStatus(setRapidOcrStatus));

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (useAppStore.getState().activeView === "settings") {
          setActiveView("translator");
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
  }, [
    init,
    syncConfig,
    setActiveView,
    handleChunkEvent,
    translate,
    setUpdateProgress,
    setErrorMessage,
    setLocalLlmProgress,
    setLocalLlmStatus,
    setRapidOcrProgress,
    setRapidOcrStatus,
  ]);

  return (
    <div className="h-screen w-screen p-1.5">
      {activeView === "settings" ? <SettingsPanel /> : <TranslatorCard />}
    </div>
  );
}
