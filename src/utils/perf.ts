import { reportPerfSample } from "../services/tauri";

/**
 * Frontend performance marks. Only durations leave this module — never
 * text, images or keys. Samples go to the Rust-side registry and are
 * summarised (count / avg / min / max / last) in the diagnostics
 * export; each sample is also one `perf.sample` log line.
 */
export type PerfMetric =
  | "frontend_ready"
  | "translate_first_chunk"
  | "ocr_image_extract"
  | "cache_hit";

export function nowMs(): number {
  return typeof performance !== "undefined" ? performance.now() : Date.now();
}

/** Records `now - startedAtMs` under `metric` (fire-and-forget). */
export function recordPerfSince(metric: PerfMetric, startedAtMs: number): void {
  const elapsed = nowMs() - startedAtMs;
  if (Number.isFinite(elapsed) && elapsed >= 0) {
    void reportPerfSample(metric, elapsed).catch(() => {});
  }
}

export function recordPerf(metric: PerfMetric, elapsedMs: number): void {
  if (Number.isFinite(elapsedMs) && elapsedMs >= 0) {
    void reportPerfSample(metric, elapsedMs).catch(() => {});
  }
}
