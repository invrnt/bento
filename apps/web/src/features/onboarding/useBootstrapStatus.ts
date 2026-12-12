import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import type { SyncStatus } from "../../api/sync";
import { getSyncStatus } from "../../api/sync";
import { usePolledResource } from "../../lib/usePolledResource";

/** Why a download that has not finished is not moving right now (sync retries on its own). */
export type BootstrapProblem = "offline" | "waiting" | "error" | "paused";

export type BootstrapStatus = {
  done: number;
  /** True once the first snapshot has been applied. */
  finished: boolean;
  /** 0–100, or null while the total is unknown. */
  percent: number | null;
  /** Set while the download is not finished and sync reports it cannot move; null while it runs. */
  problem: BootstrapProblem | null;
  status: SyncStatus | null;
  total: number;
};

/** "Descargando tu biblioteca… 1.240 de 3.000" from `GET /sync/status`, polled while it runs. */
export function useBootstrapStatus(
  client: ApiClient = apiClient,
  pollIntervalMs = 1000,
  enabled = true,
): BootstrapStatus {
  const resource = usePolledResource(() => getSyncStatus(client), enabled ? pollIntervalMs : null, enabled);
  return summarizeBootstrap(enabled ? resource.data : null);
}

export function summarizeBootstrap(status: SyncStatus | null): BootstrapStatus {
  const done = Math.max(0, status?.bootstrap?.done ?? 0);
  const total = Math.max(0, status?.bootstrap?.total ?? 0);
  const running = status?.state === "bootstrapping" || (total > 0 && done < total);
  const finished = status !== null && !running;
  return {
    done,
    finished,
    percent: total > 0 ? Math.min(100, (done / total) * 100) : null,
    problem: finished ? null : bootstrapProblem(status),
    status,
    total,
  };
}

const problems: readonly BootstrapProblem[] = ["offline", "waiting", "error", "paused"];

/** The progress marker stays while sync retries, so a stuck count alone looked like a download still running. */
function bootstrapProblem(status: SyncStatus | null): BootstrapProblem | null {
  const state = status?.state;
  return problems.find((problem) => problem === state) ?? null;
}
