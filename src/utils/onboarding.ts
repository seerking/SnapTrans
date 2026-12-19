import { DEFAULT_CONFIG, type AppConfig } from "../types/translator";

export const ONBOARDING_STORAGE_KEY = "yida_onboarding_v1";
const LEGACY_ONBOARDING_STORAGE_KEY = "snaptrans_onboarding_v1";

export type EngineChoice = "offline" | "cloud" | "shortcut_only";

export function isOnboardingCompleted(): boolean {
  try {
    return (
      localStorage.getItem(ONBOARDING_STORAGE_KEY) === "done" ||
      localStorage.getItem(LEGACY_ONBOARDING_STORAGE_KEY) === "done"
    );
  } catch {
    return false;
  }
}

export function markOnboardingCompleted(): void {
  try {
    localStorage.setItem(ONBOARDING_STORAGE_KEY, "done");
  } catch {
    // ignore quota / privacy-mode errors; guide may reappear once
  }
}

/**
 * True when the loaded config shows signs of a returning user, so the
 * first-run guide must not interrupt them. A config identical to the
 * factory defaults is indistinguishable from a fresh install (the
 * backend returns defaults when no file exists yet), so it counts as
 * new; the guide then shows once and records completion.
 */
export function looksLikeExistingUser(
  config: AppConfig,
  historyCount: number
): boolean {
  if (historyCount > 0) return true;
  const d = DEFAULT_CONFIG;
  if (
    config.activeProviderId !== d.activeProviderId ||
    config.sourceLang !== d.sourceLang ||
    config.targetLang !== d.targetLang ||
    config.mouseSelectionTranslate !== d.mouseSelectionTranslate ||
    config.selectionMode !== d.selectionMode ||
    config.screenshotMode !== d.screenshotMode ||
    config.ocrEngine !== d.ocrEngine ||
    config.autoUnwrapLines !== d.autoUnwrapLines ||
    config.clipboardWatch !== d.clipboardWatch ||
    config.autoHideOnBlur !== d.autoHideOnBlur ||
    config.launchAtStartup !== d.launchAtStartup ||
    (config.excludedApps?.length ?? 0) > 0 ||
    config.hasOcrRemoteKey ||
    (config.ocrRemoteUrl ?? d.ocrRemoteUrl) !== d.ocrRemoteUrl ||
    config.shortcuts.screenshot !== d.shortcuts.screenshot ||
    config.shortcuts.selection !== d.shortcuts.selection ||
    config.shortcuts.toggleWindow !== d.shortcuts.toggleWindow
  ) {
    return true;
  }
  // Any stored key, renamed/repointed provider, or added/removed
  // provider means someone already set this install up.
  if (config.providers.length !== d.providers.length) return true;
  return config.providers.some((p) => {
    const def = d.providers.find((x) => x.id === p.id);
    if (!def) return true;
    return (
      Boolean(p.hasApiKey) ||
      (p.apiKey.trim() !== "" && p.apiKey !== def.apiKey) ||
      p.name !== def.name ||
      p.baseUrl !== def.baseUrl ||
      p.model !== def.model ||
      p.enabled !== def.enabled
    );
  });
}

export function shouldShowOnboarding(
  completed: boolean,
  config: AppConfig,
  historyCount: number
): boolean {
  return !completed && !looksLikeExistingUser(config, historyCount);
}
