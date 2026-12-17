import { useCallback, useEffect, useRef, useState } from "react";
import type { TakeoutAction, TakeoutApi, TakeoutImport, TakeoutPreview } from "../../api/takeout";
import { isUnfinishedTakeout, takeoutApi } from "../../api/takeout";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import type { MessageParams } from "../../lib/format";
import {
  canOpenTakeout,
  canPickDirectory,
  canPickFiles,
  openTakeout,
  pickDirectory,
  pickFiles,
  TooManyFilesError,
} from "../onboarding/desktopHost";
import { takeoutErrorKey } from "./takeoutModel";

/** Native pickers; the desktop bridge by default, fakes in tests. */
export type TakeoutPickers = {
  available: () => boolean;
  /**
   * Opens takeout.google.com through the host, which the app window cannot do itself (it opens no new windows).
   * `false` when the host cannot: the link then opens as a plain link (a new browser tab).
   */
  openTakeout?: () => boolean;
  pickFolder: () => Promise<string | null>;
  /** Rejects with `TooManyFilesError` when more files were picked than the engine takes. */
  pickZips: () => Promise<string[]>;
};

export const desktopTakeoutPickers: TakeoutPickers = {
  available: () => canPickFiles() && canPickDirectory(),
  openTakeout: () => {
    if (!canOpenTakeout()) return false;
    openTakeout().catch(() => undefined);
    return true;
  },
  pickFolder: () => pickDirectory(t("takeout.pick.folderTitle")),
  pickZips: () =>
    pickFiles({ extensions: ["zip"], filterName: t("takeout.pick.zipFilter"), title: t("takeout.pick.zipsTitle") }),
};

/**
 * `loading`: looking for an unfinished import; `choose`: explanation and pickers; `previewing`/`preview`: the counts of
 * the chosen export; `starting`: waiting for the start request; `progress`: an import (running or finished).
 */
export type TakeoutStep = "loading" | "choose" | "previewing" | "preview" | "starting" | "progress";

export type TakeoutImportState = {
  act: (action: TakeoutAction) => Promise<void>;
  /** A pause/resume/cancel request is in flight. */
  acting: TakeoutAction | null;
  back: () => void;
  canPick: boolean;
  choosePaths: (paths: string[]) => Promise<void>;
  current: TakeoutImport | null;
  error: MessageKey | null;
  /** Values for the `{…}` placeholders of `error`. */
  errorParams?: MessageParams;
  /** See `TakeoutPickers.openTakeout`: `true` when the host opened the page (the link must not navigate). */
  openTakeout: () => boolean;
  paths: string[];
  pickFolder: () => Promise<void>;
  pickZips: () => Promise<void>;
  preview: TakeoutPreview | null;
  start: () => Promise<void>;
  step: TakeoutStep;
};

export const takeoutPollMs = 2_000;

function isOlder(candidate: TakeoutImport, shown: TakeoutImport): boolean {
  return candidate.id === shown.id && Date.parse(candidate.updated_at) < Date.parse(shown.updated_at);
}

/** Pick → preview → start → follow one Google Takeout import (polls while it is unfinished). */
export function useTakeoutImport({
  api = takeoutApi,
  pickers = desktopTakeoutPickers,
  pollIntervalMs = takeoutPollMs,
}: {
  api?: TakeoutApi;
  pickers?: TakeoutPickers;
  pollIntervalMs?: number;
} = {}): TakeoutImportState {
  const [step, setStep] = useState<TakeoutStep>("loading");
  const [paths, setPaths] = useState<string[]>([]);
  const [preview, setPreview] = useState<TakeoutPreview | null>(null);
  const [current, setCurrent] = useState<TakeoutImport | null>(null);
  const [failure, setFailure] = useState<{ key: MessageKey; params?: MessageParams } | null>(null);
  const setError = useCallback((key: MessageKey | null, params?: MessageParams) => {
    setFailure(key ? { key, params } : null);
  }, []);
  const [acting, setActing] = useState<TakeoutAction | null>(null);
  const alive = useRef(true);
  // Callers may pass a new `api` object on every render; requests always use the latest one.
  const apiRef = useRef(api);
  apiRef.current = api;
  // The latest request wins: a slow preview for files the person already replaced must not show.
  const previewRequest = useRef(0);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  // On open, an unfinished import (running, paused, waiting for its files) takes the dialog over.
  useEffect(() => {
    let cancelled = false;
    apiRef.current.list().then(
      ({ imports }) => {
        if (cancelled) return;
        const unfinished = imports.find((item) => isUnfinishedTakeout(item.status));
        if (unfinished) {
          setCurrent(unfinished);
          setStep("progress");
        } else {
          setStep("choose");
        }
      },
      () => {
        if (!cancelled) setStep("choose");
      },
    );
    return () => {
      cancelled = true;
    };
  }, []);

  const currentId = current?.id ?? null;
  const polling = step === "progress" && current !== null && isUnfinishedTakeout(current.status);

  useEffect(() => {
    if (!polling || !currentId) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    const tick = () => {
      timer = setTimeout(() => {
        apiRef.current.get(currentId).then(
          (next) => {
            if (stopped) return;
            // A poll that left before a pause/resume/cancel answer must not undo it.
            setCurrent((shown) => (shown && isOlder(next, shown) ? shown : next));
            tick();
          },
          () => {
            if (!stopped) tick();
          },
        );
      }, pollIntervalMs);
    };
    tick();
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [currentId, pollIntervalMs, polling]);

  const choosePaths = useCallback(
    async (chosen: string[]) => {
      if (chosen.length === 0) return;
      const request = ++previewRequest.current;
      setPaths(chosen);
      setPreview(null);
      setError(null);
      setStep("previewing");
      try {
        const result = await apiRef.current.preview(chosen);
        if (!alive.current || request !== previewRequest.current) return;
        setPreview(result);
        setStep("preview");
      } catch (caught) {
        if (!alive.current || request !== previewRequest.current) return;
        setError(takeoutErrorKey(caught));
        setStep("choose");
      }
    },
    [setError],
  );

  const pick = useCallback(
    async (run: () => Promise<string[]>) => {
      setError(null);
      try {
        await choosePaths(await run());
      } catch (caught) {
        if (!alive.current) return;
        if (caught instanceof TooManyFilesError) setError("takeout.error.tooManyFiles", { count: caught.maxFiles });
        else setError("takeout.error.generic");
      }
    },
    [choosePaths, setError],
  );

  const start = useCallback(async () => {
    if (paths.length === 0) return;
    setError(null);
    setStep("starting");
    try {
      const started = await apiRef.current.start(paths);
      if (!alive.current) return;
      setCurrent(started);
      setStep("progress");
    } catch (caught) {
      if (!alive.current) return;
      setError(takeoutErrorKey(caught));
      setStep("preview");
    }
  }, [paths, setError]);

  const act = useCallback(
    async (action: TakeoutAction) => {
      if (!currentId) return;
      setError(null);
      setActing(action);
      try {
        const next = await apiRef.current.act(currentId, action);
        if (alive.current) setCurrent(next);
      } catch (caught) {
        if (alive.current) setError(takeoutErrorKey(caught));
      } finally {
        if (alive.current) setActing(null);
      }
    },
    [currentId, setError],
  );

  const back = useCallback(() => {
    previewRequest.current += 1;
    setPaths([]);
    setPreview(null);
    setCurrent(null);
    setError(null);
    setStep("choose");
  }, [setError]);

  return {
    act,
    acting,
    back,
    canPick: pickers.available(),
    choosePaths,
    current,
    error: failure?.key ?? null,
    errorParams: failure?.params,
    openTakeout: () => pickers.openTakeout?.() ?? false,
    paths,
    pickFolder: () =>
      pick(async () => {
        const folder = await pickers.pickFolder();
        return folder ? [folder] : [];
      }),
    pickZips: () => pick(pickers.pickZips),
    preview,
    start,
    step,
  };
}
