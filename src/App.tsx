import { useEffect } from "react";
import { TranslatorCard } from "./components/TranslatorCard";
import { SettingsPanel } from "./components/SettingsPanel";
import { useAppStore } from "./store/useAppStore";
import {
  hideCurrentWindow,
  subscribeIncomingText,
  subscribeSystemError,
  subscribeTranslateChunks,
  subscribeUpdateProgress,
} from "./services/tauri";

export default function App() {
  const {
    activeView,
    init,
    handleChunkEvent,
    translate,
    setUpdateProgress,
    setErrorMessage,
  } = useAppStore();

  useEffect(() => {
    void init();

    let unlistenChunk: (() => void) | undefined;
    let unlistenIncoming: (() => void) | undefined;
    let unlistenUpdate: (() => void) | undefined;
    let unlistenError: (() => void) | undefined;

    void subscribeTranslateChunks(handleChunkEvent).then((fn) => {
      unlistenChunk = fn;
    });
    void subscribeIncomingText((text) => {
      void translate(text);
    }).then((fn) => {
      unlistenIncoming = fn;
    });
    void subscribeUpdateProgress((progress) => {
      setUpdateProgress(progress);
    }).then((fn) => {
      unlistenUpdate = fn;
    });
    void subscribeSystemError((msg) => {
      setErrorMessage(msg);
    }).then((fn) => {
      unlistenError = fn;
    });

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        void hideCurrentWindow();
      }
    };
    window.addEventListener("keydown", onKeyDown);

    return () => {
      unlistenChunk?.();
      unlistenIncoming?.();
      unlistenUpdate?.();
      unlistenError?.();
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [init, handleChunkEvent, translate, setUpdateProgress, setErrorMessage]);

  return (
    <div className="h-screen w-screen p-1.5">
      {activeView === "settings" ? <SettingsPanel /> : <TranslatorCard />}
    </div>
  );
}
