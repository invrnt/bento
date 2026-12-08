import { Star } from "lucide-react";
import { useEffect } from "react";

import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { canOpenRepository, openRepository } from "../onboarding/desktopHost";

/**
 * One-time GitHub star invitation for the desktop app: a single toast, never again once shown.
 * It waits until Bento is in regular use (third app start, three days after the first) and a minute into the session.
 */

const storageKey = "bento.starPrompt";
const minStarts = 3;
const minAgeMs = 3 * 24 * 60 * 60 * 1000;
export const starPromptDelayMs = 60_000;
const toastDurationMs = 20_000;

export type StarPromptState = { answered: boolean; firstSeenAt: number; starts: number };

export function readStarPromptState(): StarPromptState | null {
  try {
    const raw = window.localStorage.getItem(storageKey);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<StarPromptState>;
    if (typeof parsed.firstSeenAt !== "number" || typeof parsed.starts !== "number") return null;
    return { answered: parsed.answered === true, firstSeenAt: parsed.firstSeenAt, starts: parsed.starts };
  } catch {
    return null;
  }
}

function writeStarPromptState(state: StarPromptState): boolean {
  try {
    window.localStorage.setItem(storageKey, JSON.stringify(state));
    return true;
  } catch {
    return false;
  }
}

/** Counts this app start and says whether the invitation is due. Pure on `now`, so tests drive the clock. */
export function registerStartAndCheck(now: number): boolean {
  const previous = readStarPromptState();
  const state: StarPromptState = previous
    ? { ...previous, starts: previous.starts + 1 }
    : { answered: false, firstSeenAt: now, starts: 1 };
  // Storage blocked: never prompt, since "only once" could not be kept.
  if (!writeStarPromptState(state)) return false;
  return !state.answered && state.starts >= minStarts && now - state.firstSeenAt >= minAgeMs;
}

function markAnswered(): boolean {
  const state = readStarPromptState();
  return state ? writeStarPromptState({ ...state, answered: true }) : false;
}

// Per renderer session: whether this start was counted and, if so, whether the invitation is due.
let sessionDue: boolean | null = null;

/** Mount once inside the app (after onboarding). Does nothing in a browser or an older desktop build. */
export function useStarPrompt(enabled: boolean): void {
  useEffect(() => {
    if (!enabled || !canOpenRepository()) return;
    sessionDue ??= registerStartAndCheck(Date.now());
    if (!sessionDue) return;

    const timer = window.setTimeout(() => {
      sessionDue = false;
      if (!markAnswered()) return;
      showToast({
        action: { label: t("starPrompt.action"), onAction: () => openRepository().catch(() => undefined) },
        durationMs: toastDurationMs,
        icon: <Star />,
        message: t("starPrompt.message"),
      });
    }, starPromptDelayMs);
    return () => window.clearTimeout(timer);
  }, [enabled]);
}

/** Test seam: start a fresh renderer session. */
export function resetStarPromptSession(): void {
  sessionDue = null;
}
