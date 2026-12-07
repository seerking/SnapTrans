import { useEffect, useRef, useState } from "react";
import {
  captureAndOcrRegion,
  closeScreenshotOverlay,
  fetchScreenshotBmpBlobUrl,
  subscribeOverlayActivate,
  subscribeOverlayClear,
} from "../services/tauri";

interface Point {
  x: number;
  y: number;
}

interface PhysicalDims {
  physicalWidth: number;
  physicalHeight: number;
}

export function ScreenshotOverlay() {
  const [blobUrl, setBlobUrl] = useState<string>("");
  const [dims, setDims] = useState<PhysicalDims | null>(null);
  const [start, setStart] = useState<Point | null>(null);
  const [current, setCurrent] = useState<Point | null>(null);
  const [busy, setBusy] = useState(false);
  const blobUrlRef = useRef<string>("");

  const replaceBlobUrl = (next: string) => {
    if (blobUrlRef.current) {
      URL.revokeObjectURL(blobUrlRef.current);
    }
    blobUrlRef.current = next;
    setBlobUrl(next);
  };

  useEffect(() => {
    let unlistenActivate: (() => void) | undefined;
    let unlistenClear: (() => void) | undefined;

    void subscribeOverlayActivate(async (payload) => {
      setStart(null);
      setCurrent(null);
      setBusy(false);
      setDims(payload);
      try {
        const url = await fetchScreenshotBmpBlobUrl();
        replaceBlobUrl(url);
      } catch {
        await closeScreenshotOverlay();
      }
    }).then((fn) => {
      unlistenActivate = fn;
    });

    void subscribeOverlayClear(() => {
      setStart(null);
      setCurrent(null);
      setBusy(false);
      replaceBlobUrl("");
    }).then((fn) => {
      unlistenClear = fn;
    });

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        void closeScreenshotOverlay();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);

    return () => {
      unlistenActivate?.();
      unlistenClear?.();
      window.removeEventListener("keydown", onKeyDown, true);
      if (blobUrlRef.current) {
        URL.revokeObjectURL(blobUrlRef.current);
      }
    };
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
      const scaleX = dims
        ? dims.physicalWidth / Math.max(window.innerWidth, 1)
        : window.devicePixelRatio || 1;
      const scaleY = dims
        ? dims.physicalHeight / Math.max(window.innerHeight, 1)
        : window.devicePixelRatio || 1;

      await captureAndOcrRegion({
        x: Math.round(rect.x * scaleX),
        y: Math.round(rect.y * scaleY),
        width: Math.round(rect.width * scaleX),
        height: Math.round(rect.height * scaleY),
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
      className="relative h-screen w-screen cursor-crosshair overflow-hidden bg-slate-950 select-none"
    >
      {blobUrl && (
        <img
          src={blobUrl}
          alt=""
          draggable={false}
          className="pointer-events-none fixed inset-0 h-full w-full object-fill"
        />
      )}

      {!rect && (
        <div className="pointer-events-none fixed inset-0 bg-slate-950/30" />
      )}

      <div
        onMouseDown={(e) => e.stopPropagation()}
        onMouseUp={(e) => e.stopPropagation()}
        className="fixed top-4 left-1/2 z-20 flex -translate-x-1/2 items-center gap-3 rounded-full bg-slate-900/90 px-4 py-1.5 text-xs font-medium text-white shadow-xl"
      >
        <span>拖拽框选需要翻译的区域 · 右键或 ESC 取消</span>
        <button
          type="button"
          onClick={() => void closeScreenshotOverlay()}
          className="rounded-full bg-white/15 px-2.5 py-0.5 text-[11px] transition hover:bg-rose-500"
        >
          退出
        </button>
      </div>

      {rect && (
        <div
          style={{
            left: rect.x,
            top: rect.y,
            width: rect.width,
            height: rect.height,
          }}
          className="pointer-events-none fixed z-10 border-2 border-sky-400 bg-transparent shadow-[0_0_0_9999px_rgba(2,6,23,0.48)]"
        >
          <span className="absolute -top-6 left-0 rounded bg-sky-500 px-1.5 py-0.5 font-mono text-[10px] text-white">
            {Math.round(rect.width)} × {Math.round(rect.height)}
          </span>
        </div>
      )}
    </div>
  );
}
