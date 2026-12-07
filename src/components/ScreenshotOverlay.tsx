import { useEffect, useRef, useState } from "react";
import {
  captureAndOcrRegion,
  closeScreenshotOverlay,
  fetchScreenshotBmpBlobUrl,
  getOverlayMeta,
  showScreenshotOverlay,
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
  const [copyOnly, setCopyOnly] = useState(false);
  const blobUrlRef = useRef<string>("");

  const replaceBlobUrl = (next: string) => {
    if (blobUrlRef.current) {
      URL.revokeObjectURL(blobUrlRef.current);
    }
    blobUrlRef.current = next;
    setBlobUrl(next);
  };

  useEffect(() => {
    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    const activateWithPayload = async (payload: PhysicalDims) => {
      setStart(null);
      setCurrent(null);
      setBusy(false);
      setDims(payload);
      try {
        const url = await fetchScreenshotBmpBlobUrl();
        if (!cancelled) {
          replaceBlobUrl(url);
        } else if (url) {
          URL.revokeObjectURL(url);
        }
      } catch {
        await closeScreenshotOverlay();
      }
    };

    const register = (p: Promise<() => void>) => {
      void p.then((fn) => {
        if (cancelled) fn();
        else unlisteners.push(fn);
      });
    };

    register(subscribeOverlayActivate(activateWithPayload));

    register(
      subscribeOverlayClear(() => {
        setStart(null);
        setCurrent(null);
        setBusy(false);
        replaceBlobUrl("");
      })
    );

    // Cold-mount recovery: if overlay:activate fired before our listener registered, pull meta now
    void getOverlayMeta().then((meta) => {
      if (!cancelled && meta && !blobUrlRef.current) {
        void activateWithPayload(meta);
      }
    });

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        void closeScreenshotOverlay();
      } else if (e.key === "Tab") {
        e.preventDefault();
        setCopyOnly((prev) => !prev);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);

    return () => {
      cancelled = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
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

  const handleRightCancel = () => {
    if (start || current) {
      setStart(null);
      setCurrent(null);
      return;
    }
    void closeScreenshotOverlay();
  };

  const handleMouseUp = async (e: React.MouseEvent) => {
    if (e.button !== 0 || busy) return;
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

      await captureAndOcrRegion(
        {
          x: Math.round(rect.x * scaleX),
          y: Math.round(rect.y * scaleY),
          width: Math.round(rect.width * scaleX),
          height: Math.round(rect.height * scaleY),
        },
        copyOnly
      );
    } catch {
      await closeScreenshotOverlay();
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      onMouseDown={(e) => {
        if (busy || e.button !== 0) return;
        setStart({ x: e.clientX, y: e.clientY });
        setCurrent({ x: e.clientX, y: e.clientY });
      }}
      onMouseMove={(e) => {
        if (start && !busy) setCurrent({ x: e.clientX, y: e.clientY });
      }}
      onMouseUp={(e) => void handleMouseUp(e)}
      onContextMenu={(e) => {
        e.preventDefault();
        handleRightCancel();
      }}
      className="relative h-screen w-screen cursor-crosshair overflow-hidden bg-slate-950 select-none"
    >
      {blobUrl && (
        <img
          src={blobUrl}
          alt=""
          draggable={false}
          onLoad={() => void showScreenshotOverlay()}
          className="pointer-events-none fixed inset-0 h-full w-full object-fill"
        />
      )}

      {!rect && (
        <div className="pointer-events-none fixed inset-0 bg-slate-950/30" />
      )}

      <div
        onMouseDown={(e) => e.stopPropagation()}
        onMouseUp={(e) => e.stopPropagation()}
        className="fixed top-4 left-1/2 z-20 flex -translate-x-1/2 items-center gap-2.5 rounded-full bg-slate-900/90 px-3.5 py-1.5 text-xs font-medium text-white shadow-xl"
      >
        <div className="flex items-center rounded-full bg-white/10 p-0.5 text-[11px]">
          <button
            type="button"
            onClick={() => setCopyOnly(false)}
            className={`rounded-full px-2.5 py-0.5 transition ${
              !copyOnly ? "bg-sky-500 text-white" : "text-slate-300 hover:text-white"
            }`}
          >
            识别并翻译
          </button>
          <button
            type="button"
            onClick={() => setCopyOnly(true)}
            className={`rounded-full px-2.5 py-0.5 transition ${
              copyOnly ? "bg-teal-500 text-white" : "text-slate-300 hover:text-white"
            }`}
          >
            仅提字复制
          </button>
        </div>
        <span className="text-[11px] text-slate-300">
          Tab 切换 · 右键撤回/退出 · ESC 取消
        </span>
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
          className={`pointer-events-none fixed z-10 border-2 bg-transparent shadow-[0_0_0_9999px_rgba(2,6,23,0.48)] ${
            copyOnly ? "border-teal-400" : "border-sky-400"
          }`}
        >
          <span
            className={`absolute -top-6 left-0 rounded px-1.5 py-0.5 font-mono text-[10px] text-white ${
              copyOnly ? "bg-teal-500" : "bg-sky-500"
            }`}
          >
            {Math.round(rect.width)} × {Math.round(rect.height)}
            {copyOnly ? " · 仅复制" : ""}
          </span>
        </div>
      )}
    </div>
  );
}
