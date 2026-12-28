import { useCallback, useEffect, useRef, useState } from "react";
import type { CleanupApi, CleanupKind, CleanupReview } from "../../api/cleanup";
import type { CleanupSelection, SelectionSummary } from "./cleanupModel";
import {
  mergeSuggestions,
  shouldAnalyseMore,
  summarizeSelection,
  toggleAsset,
  toggleGroup,
  withoutAssets,
} from "./cleanupModel";

export type CleanupState = {
  /** Still asking for the next batch of thumbnails to analyse (similar photos). */
  analysing: boolean;
  busy: boolean;
  error: boolean;
  loading: boolean;
  /** Moves the chosen assets to the trash; resolves to how many moved (0 on failure, which `onError` reports). */
  moveToTrash(): Promise<number>;
  reload(): void;
  review: CleanupReview | null;
  selection: CleanupSelection;
  summary: SelectionSummary;
  toggleAsset(assetId: string): void;
  toggleGroup(key: string): void;
};

export type UseCleanupOptions = {
  /** Pause between two analysis requests. */
  analyseDelayMs?: number;
  api: CleanupApi;
  kind: CleanupKind;
};

export function useCleanup({ analyseDelayMs = 400, api, kind }: UseCleanupOptions): CleanupState {
  const [review, setReview] = useState<CleanupReview | null>(null);
  const [selection, setSelection] = useState<CleanupSelection>(new Set());
  const [loading, setLoading] = useState(true);
  const [analysing, setAnalysing] = useState(false);
  const [error, setError] = useState(false);
  const [busy, setBusy] = useState(false);
  const [generation, setGeneration] = useState(0);
  const seenKeys = useRef<Set<string>>(new Set());

  // biome-ignore lint/correctness/useExhaustiveDependencies: `generation` is the reload trigger
  useEffect(() => {
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    seenKeys.current = new Set();
    setLoading(true);
    setError(false);
    setReview(null);
    setSelection(new Set());

    const load = async (previousPending: number | null) => {
      try {
        const next = await api.getReview(kind);
        if (cancelled) return;
        setReview(next);
        const seen = seenKeys.current;
        setSelection((current) => mergeSuggestions(current, next, seen));
        seenKeys.current = new Set([...seen, ...next.groups.map((group) => group.key)]);
        setLoading(false);
        const more = shouldAnalyseMore(kind, next.pending, previousPending);
        setAnalysing(more);
        if (more) timer = setTimeout(() => void load(next.pending), analyseDelayMs);
      } catch {
        if (cancelled) return;
        setError(true);
        setLoading(false);
        setAnalysing(false);
      }
    };
    void load(null);
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [analyseDelayMs, api, kind, generation]);

  const summary = summarizeSelection(review, selection);

  const moveToTrash = useCallback(async () => {
    if (!review || summary.count === 0) return 0;
    setBusy(true);
    try {
      const moved = await api.moveToTrash(summary.ids);
      const removed = new Set(summary.ids);
      setReview((current) => (current ? withoutAssets(current, removed) : current));
      setSelection((current) => new Set([...current].filter((id) => !removed.has(id))));
      return moved;
    } finally {
      setBusy(false);
    }
  }, [api, review, summary.count, summary.ids]);

  return {
    analysing,
    busy,
    error,
    loading,
    moveToTrash,
    reload: () => setGeneration((value) => value + 1),
    review,
    selection,
    summary,
    toggleAsset: (assetId) => {
      setSelection((current) => toggleAsset(current, assetId));
    },
    toggleGroup: (key) => {
      const group = review?.groups.find((item) => item.key === key);
      if (!group) return;
      setSelection((current) => toggleGroup(current, group));
    },
  };
}
