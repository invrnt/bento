import { describe, expect, it } from "vitest";
import type { Activity } from "../../api/activity";
import type { WorkSummary } from "../../api/work";
import {
  describeWorkStatus,
  formatEta,
  formatRate,
  normalizeWorkSummary,
  redactText,
  upToDateGroups,
  visibleGroups,
  workErrorText,
  workPollInterval,
} from "../../features/activity/workModel";

const idleStats = { active: 0, bytes_done: 0, bytes_total: 0, eta_seconds: null, queued: 0 };

function activity(overrides: Partial<Activity> = {}): Activity {
  return { attention: [], downloads: idleStats, summary: "up_to_date", uploads: idleStats, ...overrides };
}

function summary(state: WorkSummary["headline"]["state"], overrides: Partial<WorkSummary> = {}): WorkSummary {
  return normalizeWorkSummary({
    headline: { eta_seconds: state === "working" ? 600 : null, group: state === "working" ? "uploads" : null, state },
    paused: state === "paused",
    ...overrides,
  });
}

describe("work summary model", () => {
  it("normalizes partial payloads and drops unknown groups", () => {
    const normalized = normalizeWorkSummary({
      attention: [{ group: "thumbnails", job_id: "j1" }, { group: "mystery", job_id: "j2" }, { job_id: 3 }],
      groups: [
        { done: 2, id: "uploads", state: "active", total: 5 },
        { id: "telepathy", state: "active" },
      ],
      headline: { state: "weird" },
      up_to_date: ["trash", "nope"],
    });

    expect(normalized.headline).toEqual({ eta_seconds: null, group: null, state: "idle" });
    expect(normalized.groups.map((group) => group.id)).toEqual(["uploads"]);
    expect(normalized.attention).toHaveLength(1);
    expect(normalized.attention[0]).toMatchObject({ can_retry: false, file_name: null, job_id: "j1" });
    expect(normalized.up_to_date).toEqual(["trash"]);
    expect(normalized.repair).toBeNull();
    expect(normalizeWorkSummary(null).paused).toBe(false);
  });

  it("shows active and paused groups and never an idle one, nor an idle pill for a busy group", () => {
    const work = normalizeWorkSummary({
      groups: [
        { id: "smart_search", state: "active", total: 10 },
        { id: "thumbnails", state: "idle" },
        { id: "text_extraction", state: "paused", total: 3 },
      ],
      up_to_date: ["thumbnails", "smart_search", "trash", "trash"],
    });

    expect(visibleGroups(work).map((group) => group.id)).toEqual(["smart_search", "text_extraction"]);
    expect(upToDateGroups(work)).toEqual(["thumbnails", "trash"]);
  });

  it("polls fast while work moves or a repair runs", () => {
    expect(workPollInterval(summary("working"))).toBe(3000);
    const repair = { done: 0, id: "r", scope: "missing_only", state: "queued", total: 0 } as const;
    expect(workPollInterval(summary("idle", { repair }))).toBe(3000);
    expect(workPollInterval(summary("idle"))).toBe(15000);
    expect(workPollInterval(null)).toBe(15000);
  });

  it("formats rates and ETAs humanely", () => {
    expect(formatRate(30)).toBe("~30 por minuto");
    expect(formatRate(2.25)).toBe("~2,3 por minuto");
    expect(formatRate(0.2)).toBe("~12 por hora");
    expect(formatRate(0)).toBeNull();
    expect(formatRate(null)).toBeNull();
    expect(formatEta(3300)).toBe("quedan ~55 min");
    expect(formatEta(null)).toBeNull();
  });

  it("maps error codes to readable sentences, with a per-group fallback", () => {
    expect(workErrorText({ error_code: "file_corrupt", group: "thumbnails" })).toBe("El archivo parece dañado.");
    expect(workErrorText({ error_code: "path_not_found", group: "uploads" })).toBe(
      "El archivo ya no está en este equipo.",
    );
    expect(workErrorText({ error_code: "brand_new_code", group: "uploads" })).toBe("No se pudo subir a tu nube.");
  });

  it("redacts local paths from free text", () => {
    expect(redactText("failed at /home/ana/Fotos/a.jpg and C:\\Users\\Ana\\b.pdf")).toBe("failed at [path] and [path]");
  });
});

describe("top-bar status", () => {
  it("follows the headline state", () => {
    expect(describeWorkStatus(summary("idle"), activity())).toMatchObject({ label: "Todo al día", tone: "success" });
    expect(describeWorkStatus(summary("working"), activity())).toMatchObject({
      detail: "Subiendo tus archivos a tu nube · quedan ~10 min",
      label: "Trabajando…",
      tone: "active",
    });
    expect(describeWorkStatus(summary("paused"), activity())).toMatchObject({ label: "Pausado", tone: "idle" });
    expect(describeWorkStatus(summary("attention"), activity())).toMatchObject({
      label: "Necesita atención",
      tone: "warning",
    });
  });

  it("lets a removed device or a lost connection outrank the work", () => {
    expect(describeWorkStatus(summary("working"), activity({ summary: "offline" })).label).toBe(
      "Sin conexión — se reanudará solo",
    );
  });

  it("falls back to the cloud status while the summary is unavailable", () => {
    expect(describeWorkStatus(null, activity({ summary: "syncing" })).label).toBe("Sincronizando…");
    expect(describeWorkStatus(null, null, new Error("down")).label).toBe("Estado no disponible");
    expect(describeWorkStatus(null, null).label).toBe("Comprobando…");
  });
});
