import type { IpcError } from "../types/translator";

const IPC_ERROR_HINTS: Record<string, string> = {
  auth: "请到「设置」中填写或检查 API Key / Token 后重试",
  config: "请到「设置」中检查接口地址与引擎配置",
  network: "请检查网络或代理后重试",
  download: "可切换下载源后重试，已下载部分会断点续传",
  engine: "可稍后重试，或切换其他翻译 / OCR 引擎",
  io: "请检查磁盘空间与文件权限后重试",
};

function isIpcError(err: unknown): err is IpcError {
  return (
    typeof err === "object" &&
    err !== null &&
    typeof (err as IpcError).code === "string" &&
    typeof (err as IpcError).message === "string"
  );
}

/**
 * Renders an IPC failure for display: the backend message verbatim, plus an
 * actionable hint derived from the structured error code when available.
 * Plain string / Error failures (not yet migrated commands) pass through
 * unchanged, and a hint is skipped when the message already says it.
 */
export function formatIpcError(err: unknown): string {
  if (isIpcError(err)) {
    const hint = IPC_ERROR_HINTS[err.code];
    const alreadyActionable =
      /请先|请切换|请改用|请勿重复|请等待|已是最新|切换下载源|断点续传/.test(
        err.message
      );
    if (!hint || alreadyActionable || err.message.includes(hint)) {
      return err.message;
    }
    return `${err.message}（${hint}）`;
  }
  if (err instanceof Error) return err.message;
  return String(err);
}

export function formatMb(bytes?: number): string {
  if (!bytes) return "0 MB";
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function isLocalProviderUrl(url: string): boolean {
  try {
    const parsed = new URL(url.trim());
    return (
      parsed.hostname === "localhost" ||
      parsed.hostname === "127.0.0.1" ||
      parsed.hostname === "::1" ||
      parsed.hostname === "[::1]"
    );
  } catch {
    return false;
  }
}

export function unwrapOcrLines(text: string): string {
  return text
    .replace(/([A-Za-z])-\r?\n([a-z])/g, "$1$2")
    .replace(/\r?\n+/g, " ")
    .replace(/\s{2,}/g, " ")
    .trim();
}
