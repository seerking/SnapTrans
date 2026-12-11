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
  const activateSeqRef = useRef(0);
  const activatingRef = useRef(false);
  const startRef = useRef<Point | null>(null);
  const currentRef = useRef<Point | null>(null);
  const busyRef = useRef(false);
  const dimsRef = useRef<PhysicalDims | null>(null);
  const copyOnlyRef = useRef(false);

  startRef.current = start;
  currentRef.current = current;
  busyRef.current = busy;
  dimsRef.current = dims;
  copyOnlyRef.current = copyOnly;

  const replaceBlobUrl = (next: string) => {
    if (blobUrlRef.current) {
      URL.revokeObjectURL(blobUrlRef.current);
    }
    blobUrlRef.current = next;
    setBlobUrl(next);
  };

  const commitSelection = async () => {
    const s = startRef.current;
    const c = currentRef.current;
    if (!s || !c || busyRef.current) return;

    const x = Math.max(0, Math.min(s.x, c.x));
    const y = Math.max(0, Math.min(s.y, c.y));
    const x2 = Math.min(window.innerWidth, Math.max(s.x, c.x));
    const y2 = Math.min(window.innerHeight, Math.max(s.y, c.y));
    const width = x2 - x;
    const height = y2 - y;

    if (width < 8 || height < 8) {
      setStart(null);
      setCurrent(null);
      return;
    }

    setBusy(true);
    busyRef.current = true;
    try {
      const d = dimsRef.current;
      const scaleX = d
        ? d.physicalWidth / Math.max(window.innerWidth, 1)
        : window.devicePixelRatio || 1;
      const scaleY = d
        ? d.physicalHeight / Math.max(window.innerHeight, 1)
        : window.devicePixelRatio || 1;

      await captureAndOcrRegion(
        {
          x: Math.round(x * scaleX),
          y: Math.round(y * scaleY),
          width: Math.round(width * scaleX),
          height: Math.round(height * scaleY),
        },
        copyOnlyRef.current
      );
    } catch {
      await closeScreenshotOverlay();
    } finally {
      setBusy(false);
      busyRef.current = false;
      setStart(null);
      setCurrent(null);
    }
  };

  useEffect(() => {
    let cancelled = false;
    const unlisteners: Array<() => void> = [];

    const activateWithPayload = async (payload: PhysicalDims) => {
      const seq = ++activateSeqRef.current;
      activatingRef.current = true;
      setStart(null);
      setCurrent(null);
      setBusy(false);
      setDims(payload);
      try {
        const url = await fetchScreenshotBmpBlobUrl();
        if (!cancelled && seq === activateSeqRef.current) {
          replaceBlobUrl(url);
        } else if (url) {
          URL.revokeObjectURL(url);
        }
      } catch {
        if (!cancelled && seq === activateSeqRef.current) {
          await closeScreenshotOverlay();
        }
      } finally {
        if (seq === activateSeqRef.current) {
          activatingRef.current = false;
        }
      }
    };

    const register = (p: Promise<() => void>) => {
      void p
        .then((fn) => {
          if (cancelled) fn();
          else unlisteners.push(fn);
        })
        .catch(() => {});
    };

    register(subscribeOverlayActivate(activateWithPayload));

    register(
      subscribeOverlayClear(() => {
        activateSeqRef.current += 1;
        activatingRef.current = false;
        setStart(null);
        setCurrent(null);
        setBusy(false);
        replaceBlobUrl("");
      })
    );

    // Cold-mount recovery: only pull meta if no activation is already in flight or painted
    void getOverlayMeta()
      .then((meta) => {
        if (!cancelled && meta && !blobUrlRef.current && !activatingRef.current) {
          void activateWithPayload(meta);
        }
      })
      .catch(() => {});

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        void closeScreenshotOverlay();
      } else if (e.key === "Tab") {
        e.preventDefault();
        setCopyOnly((prev) => !prev);
      }
    };

    const onWindowMouseUp = (e: MouseEvent) => {
      if (e.button === 0 && startRef.current && !busyRef.current) {
        void commitSelection();
      }
    };

    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("mouseup", onWindowMouseUp, true);

    return () => {
      cancelled = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("mouseup", onWindowMouseUp, true);
      if (blobUrlRef.current) {
        URL.revokeObjectURL(blobUrlRef.current);
      }
    };
  }, []);

  const rect =
    start && current
      ? {
          x: Math.max(0, Math.min(start.x, current.x)),
          y: Math.max(0, Math.min(start.y, current.y)),
          width: Math.abs(
            Math.max(0, Math.min(window.innerWidth, current.x)) -
              Math.max(0, Math.min(window.innerWidth, start.x))
          ),
          height: Math.abs(
            Math.max(0, Math.min(window.innerHeight, current.y)) -
              Math.max(0, Math.min(window.innerHeight, start.y))
          ),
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

  return (
    <div
      onMouseDown={(e) => {
        if (busy || e.button !== 0) return;
        setStart({ x: e.clientX, y: e.clientY });
        setCurrent({ x: e.clientX, y: e.clientY });
      }}
      onMouseMove={(e) => {
        if (!start || busy) return;
        if ((e.buttons & 1) === 0) {
          void commitSelection();
          return;
        }
        setCurrent({ x: e.clientX, y: e.clientY });
      }}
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
          onError={() => void closeScreenshotOverlay()}
          className="pointer-events-none fixed inset-0 h-full w-full object-fill"
        />
      )}

      {!rect && (
        <div className="pointer-events-none fixed inset-0 bg-slate-950/30" />
      )}

      <div
        onMouseDown={(e) => e.stopPropagation()}
        onMouseUp={(e) => {
          if (!start) e.stopPropagation();
        }}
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
            className={`absolute left-0 rounded px-1.5 py-0.5 font-mono text-[10px] text-white ${
              rect.y < 28 ? "top-1 left-1" : "-top-6"
            } ${copyOnly ? "bg-teal-500" : "bg-sky-500"}`}
          >
            {Math.round(rect.width)} × {Math.round(rect.height)}
            {copyOnly ? " · 仅复制" : ""}
          </span>
        </div>
      )}
    </div>
  );
}
