import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { clearToasts, useToasts } from "../../components/Toast";
import {
  readStarPromptState,
  registerStartAndCheck,
  resetStarPromptSession,
  starPromptDelayMs,
  useStarPrompt,
} from "../../features/feedback/starPrompt";

const day = 24 * 60 * 60 * 1000;

function installBridge() {
  const openRepository = vi.fn(async () => undefined);
  window.bento = { openRepository } as unknown as typeof window.bento;
  return openRepository;
}

function seed(state: { answered?: boolean; firstSeenAt: number; starts: number }) {
  window.localStorage.setItem("bento.starPrompt", JSON.stringify({ answered: false, ...state }));
}

beforeEach(() => {
  window.localStorage.clear();
  resetStarPromptSession();
  clearToasts();
});

afterEach(() => {
  vi.useRealTimers();
  delete window.bento;
});

describe("star prompt schedule", () => {
  it("waits for the third start and three days of use", () => {
    const first = Date.UTC(2026, 0, 1);
    expect(registerStartAndCheck(first)).toBe(false);
    expect(registerStartAndCheck(first + 4 * day)).toBe(false);
    expect(registerStartAndCheck(first + 2 * day)).toBe(false);
    expect(registerStartAndCheck(first + 3 * day)).toBe(true);
    expect(readStarPromptState()).toEqual({ answered: false, firstSeenAt: first, starts: 4 });
  });

  it("never comes back once answered", () => {
    seed({ answered: true, firstSeenAt: 0, starts: 10 });
    expect(registerStartAndCheck(30 * day)).toBe(false);
  });
});

describe("useStarPrompt", () => {
  it("shows one toast a minute into a due session, then never again", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(10 * day);
    const openRepository = installBridge();
    seed({ firstSeenAt: 0, starts: 5 });

    const toasts = renderHook(() => useToasts());
    const { unmount } = renderHook(() => useStarPrompt(true));
    expect(toasts.result.current).toHaveLength(0);

    act(() => vi.advanceTimersByTime(starPromptDelayMs));
    expect(toasts.result.current).toHaveLength(1);
    expect(toasts.result.current[0]?.message).toMatch(/GitHub/u);
    expect(readStarPromptState()?.answered).toBe(true);

    await act(async () => toasts.result.current[0]?.action?.onAction());
    expect(openRepository).toHaveBeenCalledTimes(1);

    unmount();
    clearToasts();
    resetStarPromptSession();
    renderHook(() => useStarPrompt(true));
    act(() => vi.advanceTimersByTime(starPromptDelayMs * 2));
    expect(toasts.result.current).toHaveLength(0);
  });

  it("does nothing in a browser without the desktop bridge", () => {
    vi.useFakeTimers();
    seed({ firstSeenAt: 0, starts: 5 });
    const toasts = renderHook(() => useToasts());
    renderHook(() => useStarPrompt(true));
    act(() => vi.advanceTimersByTime(starPromptDelayMs));
    expect(toasts.result.current).toHaveLength(0);
    expect(readStarPromptState()?.starts).toBe(5);
  });

  it("does not count or prompt while onboarding is showing", () => {
    installBridge();
    renderHook(() => useStarPrompt(false));
    expect(readStarPromptState()).toBeNull();
  });
});
