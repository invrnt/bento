import { useCallback, useEffect, useMemo, useRef, useState } from "react";

/** Back/forward history of visited Drive folders. Contract: docs/design/drive-explorer.md. */
export type FolderHistory = {
  back: () => void;
  canBack: boolean;
  canForward: boolean;
  forward: () => void;
};

type HistoryStack = { entries: Array<string | null>; index: number };

/**
 * Records every folder the user lands on (`currentFolderId`, `null` = root). Opening a folder by any other means pushes
 * it and drops the forward entries; `back()`/`forward()` move the cursor first and then call `navigate`, so the
 * resulting change of `currentFolderId` matches the cursor and adds nothing.
 */
export function useFolderHistory(
  currentFolderId: string | null,
  navigate: (folderId: string | null) => void,
): FolderHistory {
  const stackRef = useRef<HistoryStack>({ entries: [currentFolderId], index: 0 });
  const navigateRef = useRef(navigate);
  const [flags, setFlags] = useState({ canBack: false, canForward: false });

  useEffect(() => {
    navigateRef.current = navigate;
  }, [navigate]);

  const sync = useCallback(() => {
    const { entries, index } = stackRef.current;
    const canBack = index > 0;
    const canForward = index < entries.length - 1;
    setFlags((current) =>
      current.canBack === canBack && current.canForward === canForward ? current : { canBack, canForward },
    );
  }, []);

  useEffect(() => {
    const stack = stackRef.current;
    if (stack.entries[stack.index] !== currentFolderId) {
      const entries = [...stack.entries.slice(0, stack.index + 1), currentFolderId];
      stackRef.current = { entries, index: entries.length - 1 };
    }
    sync();
  }, [currentFolderId, sync]);

  const go = useCallback(
    (step: -1 | 1) => {
      const stack = stackRef.current;
      const index = stack.index + step;
      if (index < 0 || index >= stack.entries.length) {
        return;
      }
      stackRef.current = { entries: stack.entries, index };
      sync();
      navigateRef.current(stack.entries[index] ?? null);
    },
    [sync],
  );

  const back = useCallback(() => go(-1), [go]);
  const forward = useCallback(() => go(1), [go]);

  return useMemo(
    () => ({ back, canBack: flags.canBack, canForward: flags.canForward, forward }),
    [back, flags.canBack, flags.canForward, forward],
  );
}
