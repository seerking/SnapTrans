export interface HistoryItem {
  sourceText: string;
  translatedText: string;
  targetLang: string;
}

const HISTORY_STORAGE_KEY = "snaptrans_history_v1";
export const MAX_HISTORY_ITEMS = 100;

export function loadPersistedHistory(): HistoryItem[] {
  try {
    const raw = localStorage.getItem(HISTORY_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter(
        (x): x is HistoryItem =>
          x &&
          typeof x.sourceText === "string" &&
          typeof x.translatedText === "string" &&
          typeof x.targetLang === "string"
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

