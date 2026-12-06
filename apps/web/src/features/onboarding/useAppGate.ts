import { useCallback, useEffect, useState } from "react";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import type { ReconnectReason, VaultStatus } from "../../api/vault";
import { getVault, isRemovedDevice, reconnectReason } from "../../api/vault";
import { hasChosenLocalMode } from "./localMode";

export type Gate =
  | { kind: "loading" }
  /** `reconnect`: this device was attached to a cloud and lost its Telegram session. */
  | { kind: "first-run"; reconnect?: ReconnectReason }
  /** `removed`: another device removed this one; it can join again with a new identity. */
  | { kind: "locked"; removed?: true }
  | { kind: "app"; vault: VaultStatus | null }
  /** First launch and the local API never answered: say so and offer a retry instead of guessing. */
  | { kind: "unavailable" };

const cacheKey = "bento:gate";
/** One vault read may not hang the window: the API can be busy right after launch. */
export const VAULT_TIMEOUT_MS = 8_000;
/** Pauses between attempts before the gate gives up (about half a minute in total with the timeouts). */
export const VAULT_RETRY_DELAYS_MS: readonly number[] = [500, 1_000, 2_000, 4_000];

/** Decides what the window shows from the vault state and the local-mode choice. */
export function decideGate(vault: VaultStatus | null, localChosen: boolean): Gate {
  switch (vault?.state) {
    case "signed_out": {
      if (localChosen) return { kind: "app", vault };
      const reconnect = reconnectReason(vault);
      return reconnect ? { kind: "first-run", reconnect } : { kind: "first-run" };
    }
    case "no_vault":
      return localChosen ? { kind: "app", vault } : { kind: "first-run" };
    case "locked":
      return isRemovedDevice(vault) ? { kind: "locked", removed: true } : { kind: "locked" };
    case "local_only":
    case "bootstrapping":
    case "ready":
      return { kind: "app", vault };
    default:
      // Older backends or a temporarily unreachable API: never block the library.
      return { kind: "app", vault: null };
  }
}

export type AppGate = {
  gate: Gate;
  /** Re-reads the vault and re-decides (used after setup, join or sign-out). */
  refresh: () => Promise<Gate>;
  /** Forces a gate, e.g. to reopen setup from Settings. */
  setGate: (gate: Gate) => void;
};

type GateOptions = {
  timeoutMs?: number;
  retryDelaysMs?: readonly number[];
  sleep?: (ms: number) => Promise<void>;
};

/** Reads the vault, retrying transient failures and timeouts; `null` when every attempt failed. */
export async function readVaultWithRetry(client: ApiClient, options: GateOptions = {}): Promise<VaultStatus | null> {
  const timeoutMs = options.timeoutMs ?? VAULT_TIMEOUT_MS;
  const delays = options.retryDelaysMs ?? VAULT_RETRY_DELAYS_MS;
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  for (let attempt = 0; ; attempt += 1) {
    try {
      return await getVault(client, AbortSignal.timeout(timeoutMs));
    } catch {
      if (attempt >= delays.length) return null;
      await sleep(delays[attempt]);
    }
  }
}

export function useAppGate(client: ApiClient = apiClient, options: GateOptions = {}): AppGate {
  const [gate, setGateState] = useState<Gate>(() =>
    readCachedApp() ? { kind: "app", vault: null } : { kind: "loading" },
  );

  const setGate = useCallback((next: Gate) => {
    writeCachedApp(next.kind === "app");
    setGateState(next);
  }, []);

  const { timeoutMs, retryDelaysMs, sleep } = options;
  const refresh = useCallback(async () => {
    const vault = await readVaultWithRetry(client, { timeoutMs, retryDelaysMs, sleep });
    // A launch that already reached the library keeps it when the API is unreachable (never block it);
    // a first launch must not guess "app" and skip setup, so it explains and offers a retry.
    const next =
      vault === null && !readCachedApp() ? { kind: "unavailable" as const } : decideGate(vault, hasChosenLocalMode());
    setGate(next);
    return next;
  }, [client, setGate, timeoutMs, retryDelaysMs, sleep]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  return { gate, refresh, setGate };
}

function readCachedApp(): boolean {
  try {
    return window.localStorage.getItem(cacheKey) === "app";
  } catch {
    return false;
  }
}

function writeCachedApp(isApp: boolean): void {
  try {
    if (isApp) window.localStorage.setItem(cacheKey, "app");
    else window.localStorage.removeItem(cacheKey);
  } catch {
    // The cache only speeds up the next launch.
  }
}
