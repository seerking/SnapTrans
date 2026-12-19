export type HistoryKind = "translate" | "action" | "refine";

export interface HistoryItem {
  sourceText: string;
  translatedText: string;
  targetLang: string;
  /** Absent on entries persisted before P3; those never serve as cache. */
  sourceLang?: string;
  providerId?: string;
  kind?: HistoryKind;
}

export interface CacheQuery {
  sourceText: string;
  sourceLang: string;
  targetLang: string;
  providerId: string;
}

function sameCacheKey(item: HistoryItem, q: CacheQuery): boolean {
  return (
    item.kind === "translate" &&
    item.sourceText.trim() === q.sourceText.trim() &&
    item.sourceLang === q.sourceLang &&
    item.targetLang === q.targetLang &&
    item.providerId === q.providerId &&
    item.translatedText.trim().length > 0
  );
}

/**
 * Newest cached translation for the exact source + language pair +
 * provider, or null. Pure: callers decide what a hit means. Legacy
 * entries (no provider/kind) and quick-action/refine results are
 * never returned, so an explanation can not pose as a translation.
 */
export function findCachedTranslation(
  history: readonly HistoryItem[],
  query: CacheQuery
): { item: HistoryItem; index: number } | null {
  if (!query.sourceText.trim() || !query.providerId) return null;
  for (let i = history.length - 1; i >= 0; i -= 1) {
    if (sameCacheKey(history[i], query)) return { item: history[i], index: i };
  }
  return null;
}

/**
 * Inserts `entry` as newest, dropping any older entry with the same
 * kind + source + language pair + provider (other providers' results
 * for the same text are kept, they are separate cache entries).
 */
export function upsertHistoryEntry(
  history: readonly HistoryItem[],
  entry: HistoryItem,
  maxItems: number = MAX_HISTORY_ITEMS
): HistoryItem[] {
  const deduped = history.filter(
    (h) =>
      !(
        h.kind === entry.kind &&
        h.sourceText.trim() === entry.sourceText.trim() &&
        h.sourceLang === entry.sourceLang &&
        h.targetLang === entry.targetLang &&
        h.providerId === entry.providerId
      )
  );
  return [...deduped, entry].slice(-maxItems);
}

const HISTORY_STORAGE_KEY = "yida_history_v1";
/** Pre-rename key, read as fallback so history survives the rename. */
const LEGACY_HISTORY_STORAGE_KEY = "snaptrans_history_v1";
export const MAX_HISTORY_ITEMS = 100;

export function loadPersistedHistory(): HistoryItem[] {
  try {
    const raw =
      localStorage.getItem(HISTORY_STORAGE_KEY) ??
      localStorage.getItem(LEGACY_HISTORY_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter(
        (x): x is HistoryItem =>
          x &&
          typeof x.sourceText === "string" &&
          typeof x.translatedText === "string" &&
          typeof x.targetLang === "string" &&
          (x.sourceLang === undefined || typeof x.sourceLang === "string") &&
          (x.providerId === undefined || typeof x.providerId === "string") &&
          (x.kind === undefined ||
            x.kind === "translate" ||
            x.kind === "action" ||
            x.kind === "refine")
      )
      .slice(-MAX_HISTORY_ITEMS);
  } catch {
    return [];
  }
}

export function persistHistory(items: HistoryItem[]): void {
  try {
    localStorage.setItem(
      HISTORY_STORAGE_KEY,
      JSON.stringify(items.slice(-MAX_HISTORY_ITEMS))
    );
  } catch {
    // ignore quota errors
  }
}

export function isPredominantlyChinese(text: string): boolean {
  const cleaned = text.replace(/\s+/g, "");
  if (!cleaned.length) return false;
  // Japanese (Hiragana/Katakana) or Korean (Hangul) takes priority so Kanji-heavy Japanese isn't misclassified as Chinese
  if (/[\u3040-\u30ff\uac00-\ud7af]/.test(cleaned)) {
    return false;
  }
  let cjk = 0;
  for (const ch of cleaned) {
    const code = ch.codePointAt(0) ?? 0;
    if (
      (code >= 0x4e00 && code <= 0x9fff) ||
      (code >= 0x3400 && code <= 0x4dbf)
    ) {
      cjk += 1;
    }
  }
  return cjk / cleaned.length > 0.35;
}

