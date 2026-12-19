import { useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import {
  CloudDownload,
  CloudUpload,
  Eye,
  EyeOff,
  Loader2,
  LogIn,
  LogOut,
  Save,
} from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import {
  githubLoginCancel,
  githubLoginPoll,
  githubLoginStart,
  githubLogout,
  openGithubDevicePage,
  syncDownload,
  syncUpload,
} from "../services/tauri";
import { formatIpcError } from "../utils/format";

/**
 * 「配置同步」: encrypts the whole config (including API keys) with a
 * user password and stores it in a private GitHub repo, so a second
 * computer can restore everything by entering the same PAT + password.
 * The PAT / password drafts live only in this component's state and
 * are cleared after use; the store only ever holds has_* flags.
 */
export function SyncSettingsCard() {
  const {
    syncRepo,
    hasSyncToken,
    syncAutoPull,
    syncRememberPassword,
    hasSyncPassword,
    syncLastAt,
    syncGithubLogin,
    syncGithubAvatar,
    syncAuthMethod,
    updateConfig,
    syncConfig,
  } = useAppStore(
    useShallow((s) => ({
      syncRepo: s.config.syncRepo ?? "",
      hasSyncToken: Boolean(s.config.hasSyncToken),
      syncAutoPull: Boolean(s.config.syncAutoPull),
      syncRememberPassword: Boolean(s.config.syncRememberPassword),
      hasSyncPassword: Boolean(s.config.hasSyncPassword),
      syncLastAt: s.config.syncLastAt ?? null,
      syncGithubLogin: s.config.syncGithubLogin ?? "",
      syncGithubAvatar: s.config.syncGithubAvatar ?? "",
      syncAuthMethod: s.config.syncAuthMethod ?? "",
      updateConfig: s.updateConfig,
      syncConfig: s.syncConfig,
    }))
  );

  const [repoDraft, setRepoDraft] = useState(syncRepo);
  const [tokenDraft, setTokenDraft] = useState("");
  const [password, setPassword] = useState("");
  const [showToken, setShowToken] = useState(false);
  const [showPassword, setShowPassword] = useState(false);
  const [busy, setBusy] = useState<"save" | "upload" | "download" | null>(null);
  const [result, setResult] = useState<{ ok: boolean; message: string } | null>(
    null
  );

  const [loginCode, setLoginCode] = useState<string | null>(null);
  const pollTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pollGenRef = useRef(0);

  useEffect(() => {
    setRepoDraft(syncRepo);
  }, [syncRepo]);

  useEffect(
    () => () => {
      pollGenRef.current += 1;
      if (pollTimer.current) clearTimeout(pollTimer.current);
      pollTimer.current = null;
    },
    []
  );

  const stopPolling = () => {
    pollGenRef.current += 1;
    if (pollTimer.current) clearTimeout(pollTimer.current);
    pollTimer.current = null;
    setLoginCode(null);
  };

  const pollLogin = (intervalSec: number, gen: number) => {
    pollTimer.current = setTimeout(async () => {
      if (pollGenRef.current !== gen) return;
      try {
        const res = await githubLoginPoll();
        if (pollGenRef.current !== gen) return;
        if (res.status === "authorized") {
          stopPolling();
          if (res.config) syncConfig(res.config);
          setResult({
            ok: true,
            message: `已登录 GitHub（${res.login ?? ""}），同步仓库 ${res.repo ?? ""} 已就绪。设好加密密码后点上传/下载即可。`,
          });
        } else {
          pollLogin(res.interval ?? intervalSec, gen);
        }
      } catch (err) {
        if (pollGenRef.current !== gen) return;
        stopPolling();
        setResult({ ok: false, message: formatIpcError(err) });
      }
    }, Math.max(intervalSec, 1) * 1000);
  };

  const handleGithubLogin = async () => {
    stopPolling();
    setResult(null);
    const gen = pollGenRef.current;
    try {
      const start = await githubLoginStart();
      if (pollGenRef.current !== gen) return;
      setLoginCode(start.userCode);
      pollLogin(start.interval, gen);
    } catch (err) {
      if (pollGenRef.current !== gen) return;
      setResult({ ok: false, message: formatIpcError(err) });
    }
  };

  const handleCancelLogin = async () => {
    stopPolling();
    await githubLoginCancel();
  };

  const handleLogout = async () => {
    setBusy("save");
    setResult(null);
    try {
      const cfg = await githubLogout();
      syncConfig(cfg);
      setResult({ ok: true, message: "已退出 GitHub 登录，本机 Token 已清除" });
    } catch (err) {
      setResult({ ok: false, message: formatIpcError(err) });
    } finally {
      setBusy(null);
    }
  };

  /** Persists repo/token drafts so upload/download use what's on screen. */
  const saveDrafts = async () => {
    const repo = repoDraft.trim();
    const token = tokenDraft.trim();
    if (repo === syncRepo && !token) return;
    await updateConfig({
      syncRepo: repo,
      syncToken: token,
      hasSyncToken: Boolean(token) || hasSyncToken,
      ...(token ? { syncAuthMethod: "pat", syncGithubLogin: "", syncGithubAvatar: "" } : {}),
    });
    if (token) {
      setTokenDraft("");
    }
  };

  const handleSave = async () => {
    setBusy("save");
    setResult(null);
    try {
      await saveDrafts();
      setResult({ ok: true, message: "同步设置已保存到本机（Token 经 DPAPI 加密）" });
    } catch (err) {
      setResult({ ok: false, message: formatIpcError(err) });
    } finally {
      setBusy(null);
    }
  };

  const handleClearToken = async () => {
    setBusy("save");
    setResult(null);
    try {
      setTokenDraft("");
      await updateConfig({
        syncToken: "",
        hasSyncToken: false,
        syncAuthMethod: "",
        syncGithubLogin: "",
        syncGithubAvatar: "",
      });
      setResult({ ok: true, message: "已清除本机保存的 GitHub Token" });
    } catch (err) {
      setResult({ ok: false, message: formatIpcError(err) });
    } finally {
      setBusy(null);
    }
  };

  const handleSync = async (direction: "upload" | "download") => {
    if (busy) return;
    if (!password) {
      setResult({ ok: false, message: "请先输入加密密码" });
      return;
    }
    setBusy(direction);
    setResult(null);
    try {
      await saveDrafts();
      const cfg =
        direction === "upload"
          ? await syncUpload(password)
          : await syncDownload(password);
      // Refresh the whole store from the backend's sanitized config
      // (download may have replaced providers/shortcuts/etc.).
      syncConfig(cfg);
      setResult({
        ok: true,
        message:
          direction === "upload"
            ? "已加密上传到 GitHub 私有仓库"
            : "已从 GitHub 下载并应用配置（含 API Key）",
      });
    } catch (err) {
      setResult({ ok: false, message: formatIpcError(err) });
    } finally {
      setBusy(null);
    }
  };

  const toggle = async (partial: Parameters<typeof updateConfig>[0]) => {
    setResult(null);
    try {
      await updateConfig(partial);
    } catch (err) {
      setResult({ ok: false, message: formatIpcError(err) });
    }
  };

  const inputClass =
    "w-full rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 font-mono text-[11px] outline-none focus:border-sky-400 dark:border-slate-700 dark:bg-slate-900";

  return (
    <section className="space-y-2.5 rounded-xl border border-slate-200/80 bg-slate-50/70 p-3 dark:border-slate-800 dark:bg-slate-800/40">
      <div className="flex items-center justify-between">
        <div>
          <h2 className="font-semibold text-slate-700 dark:text-slate-200">
            配置同步（GitHub 私有仓库）
          </h2>
          <p className="text-[11px] text-slate-500 dark:text-slate-400">
            配置（含 API Key）先用你的密码加密，再存到你自己的私有仓库；换电脑时登录
            GitHub 并输入同一加密密码即可恢复。
          </p>
        </div>
        <span className="shrink-0 text-[10px] text-slate-400">
          {syncLastAt
            ? `上次同步：${new Date(syncLastAt).toLocaleString()}`
            : "尚未同步"}
        </span>
      </div>

      {syncAuthMethod === "oauth" && syncGithubLogin ? (
        <div className="flex items-center justify-between rounded-lg border border-emerald-200 bg-emerald-50 px-2.5 py-2 dark:border-emerald-900/60 dark:bg-emerald-950/40">
          <span className="flex items-center gap-2">
            {syncGithubAvatar ? (
              <img
                src={syncGithubAvatar}
                alt=""
                className="h-6 w-6 rounded-full"
              />
            ) : null}
            <span className="font-medium text-emerald-700 dark:text-emerald-300">
              已登录 GitHub：{syncGithubLogin}
            </span>
            <span className="text-[10px] text-slate-400">{syncRepo}</span>
          </span>
          <button
            type="button"
            disabled={busy !== null}
            onClick={() => void handleLogout()}
            className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2 py-1 text-slate-600 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-300"
            aria-label="退出 GitHub 登录"
          >
            <LogOut className="h-3.5 w-3.5" />
            退出登录
          </button>
        </div>
      ) : loginCode ? (
        <div className="space-y-1.5 rounded-lg border border-sky-200 bg-sky-50 px-2.5 py-2 dark:border-sky-900/60 dark:bg-sky-950/40">
          <p className="text-slate-600 dark:text-slate-300">
            已打开浏览器，在 GitHub 页面输入验证码完成授权：
          </p>
          <p className="text-center font-mono text-lg font-bold tracking-widest text-sky-700 dark:text-sky-300">
            {loginCode}
          </p>
          <p className="flex items-center justify-center gap-2 text-[10px] text-slate-400">
            <Loader2 className="h-3 w-3 animate-spin" />
            等待授权中…
            <button
              type="button"
              onClick={() => void openGithubDevicePage()}
              className="underline hover:text-sky-600"
              aria-label="重新打开 GitHub 授权页面"
            >
              重新打开授权页
            </button>
            <button
              type="button"
              onClick={() => void handleCancelLogin()}
              className="underline hover:text-rose-500"
              aria-label="取消 GitHub 登录"
            >
              取消
            </button>
          </p>
        </div>
      ) : (
        <button
          type="button"
          disabled={busy !== null}
          onClick={() => void handleGithubLogin()}
          className="inline-flex w-full items-center justify-center gap-1.5 rounded-lg bg-slate-900 px-3 py-2 font-medium text-white transition hover:opacity-90 disabled:opacity-50 dark:bg-slate-100 dark:text-slate-900"
          aria-label="用 GitHub 登录"
        >
          <LogIn className="h-4 w-4" />
          用 GitHub 登录（自动创建私有同步仓库）
        </button>
      )}

      <details className="rounded-lg border border-slate-200/70 px-2.5 py-1.5 dark:border-slate-700/70">
        <summary className="cursor-pointer text-[11px] text-slate-500">
          高级选项：手动填写仓库与 Token（PAT）
        </summary>
        <div className="space-y-2.5 pt-2">
      <label className="block space-y-1">
        <span className="text-slate-500">私有仓库（owner/repo）</span>
        <input
          value={repoDraft}
          onChange={(e) => setRepoDraft(e.target.value)}
          placeholder="例如 seerking/snaptrans-config"
          className={inputClass}
          aria-label="同步仓库"
        />
      </label>

      <label className="block space-y-1">
        <span className="flex items-center justify-between gap-1">
          <span className="text-slate-500">
            GitHub Token（fine-grained PAT，仅授权该仓库 Contents 读写）
          </span>
          {hasSyncToken && !tokenDraft && (
            <span className="inline-flex items-center gap-1 text-[10px] text-emerald-600 dark:text-emerald-400">
              已加密保存
              <button
                type="button"
                disabled={busy !== null}
                onClick={() => void handleClearToken()}
                className="text-slate-400 underline hover:text-rose-500 disabled:opacity-50"
                aria-label="清除已保存的 GitHub Token"
              >
                清除
              </button>
            </span>
          )}
        </span>
        <span className="relative flex items-center">
          <input
            type={showToken ? "text" : "password"}
            value={tokenDraft}
            onChange={(e) => setTokenDraft(e.target.value)}
            placeholder={
              hasSyncToken ? "已加密保存（留空保持不变）" : "github_pat_..."
            }
            className={`${inputClass} pr-7`}
            aria-label="GitHub Token"
          />
          <button
            type="button"
            onClick={() => setShowToken((v) => !v)}
            title={showToken ? "隐藏 Token" : "显示 Token"}
            className="absolute right-1.5 rounded p-0.5 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
            aria-label={showToken ? "隐藏 Token" : "显示 Token"}
          >
            {showToken ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
          </button>
        </span>
      </label>

        </div>
      </details>

      <label className="block space-y-1">
        <span className="text-slate-500">
          加密密码（至少 8 位，忘记将无法恢复远端配置）
        </span>
        <span className="relative flex items-center">
          <input
            type={showPassword ? "text" : "password"}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder="上传时设置，下载时输入同一个密码"
            className={`${inputClass} pr-7`}
            aria-label="加密密码"
          />
          <button
            type="button"
            onClick={() => setShowPassword((v) => !v)}
            title={showPassword ? "隐藏密码" : "显示密码"}
            className="absolute right-1.5 rounded p-0.5 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
            aria-label={showPassword ? "隐藏密码" : "显示密码"}
          >
            {showPassword ? (
              <EyeOff className="h-3.5 w-3.5" />
            ) : (
              <Eye className="h-3.5 w-3.5" />
            )}
          </button>
        </span>
      </label>

      <div className="space-y-1.5">
        <label className="flex items-start gap-2 text-slate-600 dark:text-slate-300">
          <input
            type="checkbox"
            checked={syncRememberPassword}
            onChange={(e) =>
              void toggle({ syncRememberPassword: e.target.checked })
            }
            className="mt-0.5 rounded accent-sky-500"
            aria-label="在本机记住加密密码"
          />
          <span>
            在本机记住加密密码（DPAPI 加密保存）
            <span className="block text-[10px] text-amber-600 dark:text-amber-400">
              风险提示：能登录你 Windows 账户的人即可解密同步配置。默认关闭；开启后将在下次上传/下载成功时保存密码
              {hasSyncPassword ? "（当前已保存）" : ""}，关闭即立即忘记。
            </span>
          </span>
        </label>
        <label className="flex items-start gap-2 text-slate-600 dark:text-slate-300">
          <input
            type="checkbox"
            checked={syncAutoPull}
            onChange={(e) => void toggle({ syncAutoPull: e.target.checked })}
            className="mt-0.5 rounded accent-sky-500"
            aria-label="启动时自动下载配置"
          />
          <span>
            启动时自动下载配置
            <span className="block text-[10px] text-slate-400">
              需同时开启「记住加密密码」并已保存密码；失败时静默跳过，不弹窗。
              {syncAutoPull && !syncRememberPassword
                ? "当前未开启记住密码，自动下载不会生效。"
                : ""}
            </span>
          </span>
        </label>
      </div>

      {result && (
        <div
          className={`rounded-lg border px-2.5 py-1.5 text-[11px] ${
            result.ok
              ? "border-emerald-200 bg-emerald-50 text-emerald-700 dark:border-emerald-900/60 dark:bg-emerald-950/40 dark:text-emerald-300"
              : "border-rose-200 bg-rose-50 text-rose-600 dark:border-rose-900/60 dark:bg-rose-950/40 dark:text-rose-300"
          }`}
        >
          {result.message}
        </div>
      )}

      <div className="flex items-center justify-end gap-1.5 pt-0.5">
        <button
          type="button"
          disabled={busy !== null}
          onClick={() => void handleSave()}
          className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 font-medium text-slate-700 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
          aria-label="保存同步设置"
        >
          {busy === "save" ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
          ) : (
            <Save className="h-3.5 w-3.5" />
          )}
          保存设置
        </button>
        <button
          type="button"
          disabled={busy !== null}
          onClick={() => void handleSync("download")}
          className="inline-flex items-center gap-1 rounded-lg border border-slate-200 bg-white px-2.5 py-1.5 font-medium text-slate-700 transition hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
          aria-label="下载到本机"
        >
          {busy === "download" ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
          ) : (
            <CloudDownload className="h-3.5 w-3.5" />
          )}
          下载到本机
        </button>
        <button
          type="button"
          disabled={busy !== null}
          onClick={() => void handleSync("upload")}
          className="inline-flex items-center gap-1.5 rounded-lg bg-gradient-to-r from-sky-500 to-teal-500 px-3 py-1.5 font-medium text-white shadow-xs transition hover:opacity-95 disabled:opacity-50"
          aria-label="上传到 GitHub"
        >
          {busy === "upload" ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin" />
          ) : (
            <CloudUpload className="h-3.5 w-3.5" />
          )}
          上传到 GitHub
        </button>
      </div>
    </section>
  );
}
