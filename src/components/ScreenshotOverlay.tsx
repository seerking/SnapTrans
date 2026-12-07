import { useEffect, useState } from "react";
import { captureAndOcrRegion, closeScreenshotOverlay } from "../services/tauri";

interface Point {
  x: number;
  y: number;
}

export function ScreenshotOverlay() {
  const [start, setStart] = useState<Point | null>(null);
  const [current, setCurrent] = useState<Point | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        void closeScreenshotOverlay();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, []);

  const rect =
    start && current
      ? {
          x: Math.min(start.x, current.x),
          y: Math.min(start.y, current.y),
          width: Math.abs(current.x - start.x),
          height: Math.abs(current.y - start.y),
        }
      : null;

  const handleMouseUp = async () => {
    if (busy) return;
    if (!rect || rect.width < 8 || rect.height < 8) {
      setStart(null);
      setCurrent(null);
      return;
    }

    setBusy(true);
    try {
      const dpr = window.devicePixelRatio || 1;
      await captureAndOcrRegion({
        x: Math.round(rect.x * dpr),
        y: Math.round(rect.y * dpr),
        width: Math.round(rect.width * dpr),
        height: Math.round(rect.height * dpr),
      });
    } catch {
      await closeScreenshotOverlay();
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      onMouseDown={(e) => {
        if (busy) return;
        if (e.button === 2) {
          void closeScreenshotOverlay();
          return;
        }
        setStart({ x: e.clientX, y: e.clientY });
        setCurrent({ x: e.clientX, y: e.clientY });
      }}
      onMouseMove={(e) => {
        if (start && !busy) setCurrent({ x: e.clientX, y: e.clientY });
      }}
      onMouseUp={() => void handleMouseUp()}
      onContextMenu={(e) => {
        e.preventDefault();
        void closeScreenshotOverlay();
      }}
      className="relative h-screen w-screen cursor-crosshair bg-slate-950/35 select-none"
    >
      <div className="pointer-events-none fixed top-4 left-1/2 -translate-x-1/2 rounded-full bg-slate-900/85 px-4 py-1.5 text-xs font-medium text-white shadow-lg">
        拖拽框选需要翻译的区域 · 右键或 ESC 取消
      </div>

      {rect && (
        <div
          style={{
            left: rect.x,
            top: rect.y,
            width: rect.width,
            height: rect.height,
          }}
          className="pointer-events-none fixed border-2 border-sky-400 bg-sky-400/10 shadow-[0_0_0_9999px_rgba(2,6,23,0.45)]"
        >
          <span className="absolute -top-6 left-0 rounded bg-sky-500 px-1.5 py-0.5 font-mono text-[10px] text-white">
            {Math.round(rect.width)} × {Math.round(rect.height)}
          </span>
        </div>
      )}
    </div>
  );
}
