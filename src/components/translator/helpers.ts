export const REFINE_PRESETS = [
  { label: "更口语", prompt: "改得更自然口语化，保留原意", feature: "polish" },
  { label: "更正式", prompt: "改得更正式、专业且书面化", feature: "polish" },
  { label: "精简要点", prompt: "提炼核心要点，表达更简洁", feature: "summarize" },
  {
    label: "解释术语",
    prompt: "保留译文，并用简短要点解释其中的专业术语或难词",
    feature: "explain",
  },
] as const;
const MAX_UPLOAD_OCR_DIM = 2400;

export async function imageBlobToPngBase64(blob: Blob): Promise<string> {
  const url = URL.createObjectURL(blob);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error("无法解析该图片格式"));
      el.src = url;
    });
    const natW = img.naturalWidth || img.width;
    const natH = img.naturalHeight || img.height;
    if (!natW || !natH) {
      throw new Error("图片尺寸无效");
    }
    const scale =
      natW > MAX_UPLOAD_OCR_DIM || natH > MAX_UPLOAD_OCR_DIM
        ? MAX_UPLOAD_OCR_DIM / Math.max(natW, natH)
        : 1;
    const w = Math.max(1, Math.round(natW * scale));
    const h = Math.max(1, Math.round(natH * scale));

    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      throw new Error("无法创建图像画布");
    }
    ctx.fillStyle = "#ffffff";
    ctx.fillRect(0, 0, w, h);
    ctx.drawImage(img, 0, 0, w, h);

    const dataUrl = canvas.toDataURL("image/png");
    const commaIdx = dataUrl.indexOf(",");
    return commaIdx >= 0 ? dataUrl.slice(commaIdx + 1) : dataUrl;
  } finally {
    URL.revokeObjectURL(url);
  }
}

export function guessSpeechLang(text: string, hint?: string | null): string {
  // Check Japanese kana and Korean Hangul BEFORE Han characters so Kanji-heavy Japanese uses ja-JP
  if (/[\u3040-\u30ff]/.test(text)) return "ja-JP";
  if (/[\uac00-\ud7af]/.test(text)) return "ko-KR";
  if (/[\u4e00-\u9fff]/.test(text)) return "zh-CN";
  if (hint && hint !== "auto") {
    if (hint === "en") return "en-US";
    if (hint === "ja") return "ja-JP";
    if (hint === "ko") return "ko-KR";
    if (hint === "fr") return "fr-FR";
    if (hint === "de") return "de-DE";
    if (hint === "es") return "es-ES";
    if (hint === "ru") return "ru-RU";
    if (hint === "pt") return "pt-BR";
    if (hint === "it") return "it-IT";
    return hint;
  }
  return "en-US";
}

