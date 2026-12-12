import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { SyncState, SyncStatus } from "../../api/sync";
import { BootstrapMeter } from "../../features/onboarding/BootstrapProgress";
import { summarizeBootstrap } from "../../features/onboarding/useBootstrapStatus";

function syncStatus(state: SyncState, done: number, total: number): SyncStatus {
  return {
    bootstrap: { done, total },
    error: null,
    last_pull_at: null,
    last_push_at: null,
    pending_ops: 0,
    state,
    waiting_until: null,
  } as SyncStatus;
}

describe("summarizeBootstrap", () => {
  it("has no problem while the download runs or once it finished", () => {
    expect(summarizeBootstrap(syncStatus("bootstrapping", 18000, 20033)).problem).toBeNull();
    expect(summarizeBootstrap(syncStatus("idle", 20033, 20033))).toMatchObject({ finished: true, problem: null });
  });

  it.each(["offline", "waiting", "error", "paused"] as const)(
    "reports %s when sync cannot move a download that has not finished",
    (state) => {
      expect(summarizeBootstrap(syncStatus(state, 18000, 20033))).toMatchObject({ finished: false, problem: state });
    },
  );
});

describe("BootstrapMeter", () => {
  it("says why a stuck download is not moving instead of only showing the count", () => {
    render(<BootstrapMeter progress={summarizeBootstrap(syncStatus("error", 18000, 20033))} />);
    expect(screen.getByText("18.000 de 20.033")).toBeInTheDocument();
    expect(
      screen.getByText("La descarga se detuvo por un error. Bento lo vuelve a intentar solo."),
    ).toBeInTheDocument();
  });

  it("shows only the count while the download runs", () => {
    render(<BootstrapMeter progress={summarizeBootstrap(syncStatus("bootstrapping", 1240, 3000))} />);
    expect(screen.getByText("1.240 de 3.000")).toBeInTheDocument();
    expect(screen.queryByText(/La descarga se detuvo/)).not.toBeInTheDocument();
  });
});
