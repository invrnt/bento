import { useCallback, useEffect, useMemo, useState } from "react";
import type { UpdateState } from "../../api/settingsDesktop";
import { desktopBridge } from "../../api/settingsDesktop";

export type UpdateController = {
  check: () => Promise<void>;
  download: () => Promise<void>;
  install: () => Promise<void>;
  state: UpdateState;
  supported: boolean;
};

/** Desktop updater state and commands (Ajustes › General and the update prompt). */
export function useUpdateController(currentVersion: string): UpdateController {
  const updater = desktopBridge()?.updates;
  const [state, setState] = useState<UpdateState>({
    currentVersion,
    installMode: "unsupported",
    status: "idle",
  });

  useEffect(() => {
    if (!updater) return;
    let active = true;
    const unsubscribe = updater.onState((next) => {
      if (active) setState(next);
    });
    void updater
      .getState()
      .then((next) => {
        if (active) setState(next);
      })
      .catch(() => {
        if (active) setState((current) => ({ ...current, error: { code: "state_unavailable" }, status: "error" }));
      });
    return () => {
      active = false;
      unsubscribe();
    };
  }, [updater]);

  const check = useCallback(async () => {
    if (!updater) return;
    try {
      setState((current) => ({ ...current, error: undefined, status: "checking" }));
      setState(await updater.check());
    } catch {
      try {
        setState(await updater.getState());
      } catch {
        setState((current) => ({ ...current, error: { code: "check_failed" }, status: "error" }));
      }
    }
  }, [updater]);

  const download = useCallback(async () => {
    if (!updater) return;
    try {
      setState(await updater.download());
    } catch {
      try {
        setState(await updater.getState());
      } catch {
        setState((current) => ({ ...current, error: { code: "download_failed" }, status: "error" }));
      }
    }
  }, [updater]);

  const install = useCallback(async () => {
    if (!updater || !canInstall(state)) return;
    try {
      // "manual" only opens the release page: the state does not change.
      if (state.installMode !== "manual") setState((current) => ({ ...current, status: "installing" }));
      await updater.install();
    } catch {
      try {
        setState(await updater.getState());
      } catch {
        setState((current) => ({ ...current, error: { code: "install_failed" }, status: "error" }));
      }
    }
  }, [state, updater]);

  return useMemo(
    () => ({ check, download, install, state, supported: Boolean(updater) }),
    [check, download, install, state, updater],
  );
}

/** Downloaded (or, when a package manager owns the install, merely available): the install button applies. */
export function canInstall(state: UpdateState): boolean {
  if (state.installMode === "manual") return state.status === "available" || state.status === "downloaded";
  return state.status === "downloaded";
}
