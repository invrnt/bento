import { describe, expect, it } from "vitest";

import type { TransferStats } from "../../api/activity";
import type { WorkGroup } from "../../api/work";
import {
  describeUploadHeadline,
  describeUploads,
  formatSpeed,
  hasDiskFullFailure,
  stallAfterSeconds,
  uploadEtaSeconds,
  uploadState,
} from "../../features/activity/uploadModel";

const stats = (overrides: Partial<TransferStats> = {}): TransferStats => ({
  active: 1,
  bytes_done: 0,
  bytes_total: 0,
  eta_seconds: null,
  queued: 0,
  ...overrides,
});

const uploads = (overrides: Partial<WorkGroup> = {}): WorkGroup => ({
  current_item: null,
  done: 2,
  eta_seconds: 600,
  id: "uploads",
  rate_per_min: 1.5,
  state: "active",
  total: 10,
  ...overrides,
});

const clear = { diskFull: false, paused: false };

describe("uploadState", () => {
  it("is moving while bytes reach Telegram", () => {
    expect(uploadState(stats({ bytes_per_second: 1000, seconds_since_progress: 0 }), clear)).toBe("moving");
  });

  it("puts pause, a full disk and a Telegram wait before the speed", () => {
    const moving = stats({ bytes_per_second: 1000, wait_seconds: 30 });
    expect(uploadState(moving, { diskFull: false, paused: true })).toBe("paused");
    expect(uploadState(moving, { diskFull: true, paused: false })).toBe("disk_full");
    expect(uploadState(moving, clear)).toBe("waiting");
  });

  it("waits a few minutes before calling a quiet upload stalled", () => {
    const quiet = (seconds: number) => stats({ bytes_per_second: 0, seconds_since_progress: seconds });
    expect(uploadState(quiet(stallAfterSeconds - 1), clear)).toBe("preparing");
    expect(uploadState(quiet(stallAfterSeconds), clear)).toBe("stalled");
  });

  it("is unknown when the engine measures nothing", () => {
    expect(uploadState(stats(), clear)).toBe("unknown");
  });
});

describe("describeUploads", () => {
  it("prefers the byte-based time left and the live speed", () => {
    const view = describeUploads(
      uploads(),
      stats({ bytes_done: 1024 ** 3, bytes_per_second: 1024 ** 2, bytes_total: 4 * 1024 ** 3, eta_seconds: 3600 }),
      { allPaused: false, diskFull: false },
    );
    expect(view.counts).toBe("2 de 10 archivos · 1 GB de 4 GB");
    expect(view.pace).toBe("1 MB/s · quedan ~1 h");
    expect(view.percent).toBe(25);
    expect(view.badge).toEqual({ label: "Avanzando", pulse: true, tone: "success" });
    expect(view.note).toBeNull();
  });

  it("falls back to files per minute without the transfer stats", () => {
    const view = describeUploads(uploads(), null, { allPaused: false, diskFull: false });
    expect(view.pace).toBe("~1,5 por minuto · quedan ~10 min");
    expect(view.percent).toBe(20);
    expect(view.badge).toBeNull();
  });

  it("explains a full disk and hides the pace", () => {
    const view = describeUploads(uploads(), stats({ bytes_per_second: 0 }), { allPaused: false, diskFull: true });
    expect(view.badge?.label).toBe("Sin espacio en disco");
    expect(view.note).toContain("Libera espacio");
    expect(view.pace).toBeNull();
  });

  it("clamps the current file's progress", () => {
    const view = describeUploads(uploads(), stats({ current_bytes_done: 900, current_bytes_total: 600 }), {
      allPaused: false,
      diskFull: false,
    });
    expect(view.current?.percent).toBe(100);
  });
});

describe("helpers", () => {
  it("formats speed only when something moves", () => {
    expect(formatSpeed(2.5 * 1024 ** 2)).toBe("2,5 MB/s");
    expect(formatSpeed(0)).toBeNull();
    expect(formatSpeed(null)).toBeNull();
  });

  it("finds disk-full failures and picks the byte ETA first", () => {
    expect(hasDiskFullFailure([{ error_code: "file_missing" }, { error_code: "disk_full" }])).toBe(true);
    expect(hasDiskFullFailure([])).toBe(false);
    expect(uploadEtaSeconds({ eta_seconds: 600 }, stats({ eta_seconds: 60 }))).toBe(60);
    expect(uploadEtaSeconds({ eta_seconds: 600 }, stats())).toBe(600);
  });

  it("builds the headline from the upload state", () => {
    const moving = describeUploads(uploads(), stats({ bytes_per_second: 1024 ** 2 }), {
      allPaused: false,
      diskFull: false,
    });
    expect(describeUploadHeadline(moving, stats({ bytes_per_second: 1024 ** 2 }), 120)).toEqual({
      detail: "Quedan unos 2 min · 1 MB/s",
      title: "Subiendo tus archivos a tu nube",
      tone: "active",
    });
    const full = describeUploads(uploads(), stats(), { allPaused: false, diskFull: true });
    expect(describeUploadHeadline(full, stats(), null)?.title).toBe("No queda espacio en este equipo");
    expect(describeUploadHeadline(null, null, null)).toBeNull();
  });
});
