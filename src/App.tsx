import { useEffect } from "react";
import { TranslatorCard } from "./components/TranslatorCard";
import { SettingsPanel } from "./components/SettingsPanel";
import { ScreenshotOverlay } from "./components/ScreenshotOverlay";
import { useAppStore } from "./store/useAppStore";
import {
  hideCurrentWindow,
  subscribeIncomingText,
  subscribeTranslateChunks,
  subscribeUpdateProgress,
} from "./services/tauri";

export default function App() {
  const isOverlayRoute = window.location.hash === "#overlay";
  const { activeView, init, handleChunkEvent, translate, setUpdateProgress } =
    useAppStore();

  useEffect(() => {
    if (isOverlayRoute) return;

    void init();

    let unlistenChunk: (() => void) | undefined;
    let unlistenIncoming: (() => void) | undefined;
    let unlistenUpdate: (() => void) | undefined;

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
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [isOverlayRoute, init, handleChunkEvent, translate, setUpdateProgress]);

  if (isOverlayRoute) {
    return <ScreenshotOverlay />;
  }

  return (
    <div className="h-screen w-screen p-1.5">
      {activeView === "settings" ? <SettingsPanel /> : <TranslatorCard />}
    </div>
  );
}
