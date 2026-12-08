import { describe, expect, it } from "vitest";
import type { DriveEntry } from "../../features/drive/driveModel";
import { activeFilterCount, applyDriveFilters, hasActiveFilters } from "../../features/drive/explorer/driveFilters";
import type { DriveFilters } from "../../features/drive/explorer/types";
import { emptyDriveFilters } from "../../features/drive/explorer/types";

const MB = 1024 * 1024;
const now = new Date(2026, 5, 15, 12, 0, 0);

function daysAgo(days: number, hours = 0): string {
  return new Date(now.getTime() - days * 24 * 60 * 60 * 1000 - hours * 60 * 60 * 1000).toISOString();
}

function file(name: string, extra: Partial<DriveEntry> = {}): DriveEntry {
  return { id: name, kind: "asset", name, sizeBytes: 10, updatedAt: daysAgo(0), ...extra };
}

function folder(name: string, extra: Partial<DriveEntry> = {}): DriveEntry {
  return { id: name, itemCount: 3, kind: "folder", name, updatedAt: daysAgo(0), ...extra };
}

function names(entries: DriveEntry[]): string[] {
  return entries.map((entry) => entry.name);
}

function filters(overrides: Partial<DriveFilters>): DriveFilters {
  return { ...emptyDriveFilters, ...overrides };
}

describe("hasActiveFilters", () => {
  it("is false for the empty filters and true for any active value", () => {
    expect(hasActiveFilters(emptyDriveFilters)).toBe(false);
    expect(hasActiveFilters(filters({ kinds: ["pdf"] }))).toBe(true);
    expect(hasActiveFilters(filters({ modified: "week" }))).toBe(true);
    expect(hasActiveFilters(filters({ size: "large" }))).toBe(true);
  });

  it("counts each kind and each active single-choice filter", () => {
    expect(activeFilterCount(filters({ kinds: ["pdf", "image"], size: "small" }))).toBe(3);
  });
});

describe("applyDriveFilters", () => {
  it("returns a copy when no filter is active", () => {
    const entries = [file("a.pdf"), folder("Docs")];
    const result = applyDriveFilters(entries, emptyDriveFilters, now);
    expect(result).toEqual(entries);
    expect(result).not.toBe(entries);
  });

  it("filters by kind using mime type and extension; folders only when selected", () => {
    const entries = [
      folder("Docs"),
      file("report.pdf"),
      file("scan", { mimeType: "application/pdf" }),
      file("photo.jpg"),
      file("notes.txt"),
    ];

    expect(names(applyDriveFilters(entries, filters({ kinds: ["pdf"] }), now))).toEqual(["report.pdf", "scan"]);
    expect(names(applyDriveFilters(entries, filters({ kinds: ["folder", "image"] }), now))).toEqual([
      "Docs",
      "photo.jpg",
    ]);
  });

  it("filters by modified date and drops entries without a date", () => {
    const entries = [
      file("today", { updatedAt: daysAgo(0, 2) }),
      file("yesterday", { updatedAt: daysAgo(1) }),
      file("five-days", { updatedAt: daysAgo(5) }),
      file("twenty-days", { updatedAt: daysAgo(20) }),
      file("half-year", { updatedAt: daysAgo(180) }),
      file("old", { updatedAt: daysAgo(400) }),
      file("undated", { updatedAt: "" }),
      file("invalid", { updatedAt: "not a date" }),
    ];

    expect(names(applyDriveFilters(entries, filters({ modified: "today" }), now))).toEqual(["today"]);
    expect(names(applyDriveFilters(entries, filters({ modified: "week" }), now))).toEqual([
      "today",
      "yesterday",
      "five-days",
    ]);
    expect(names(applyDriveFilters(entries, filters({ modified: "month" }), now))).toEqual([
      "today",
      "yesterday",
      "five-days",
      "twenty-days",
    ]);
    expect(names(applyDriveFilters(entries, filters({ modified: "year" }), now))).toEqual([
      "today",
      "yesterday",
      "five-days",
      "twenty-days",
      "half-year",
    ]);
  });

  it("treats today as the local calendar day", () => {
    const earlyMorning = new Date(2026, 5, 15, 0, 5).toISOString();
    const lateYesterday = new Date(2026, 5, 14, 23, 55).toISOString();
    const entries = [file("early", { updatedAt: earlyMorning }), file("late", { updatedAt: lateYesterday })];

    expect(names(applyDriveFilters(entries, filters({ modified: "today" }), now))).toEqual(["early"]);
  });

  it("filters by size buckets and excludes folders", () => {
    const entries = [
      folder("Docs"),
      file("tiny", { sizeBytes: 100 }),
      file("edge-1mb", { sizeBytes: MB }),
      file("mid", { sizeBytes: 50 * MB }),
      file("edge-100mb", { sizeBytes: 100 * MB }),
      file("huge", { sizeBytes: 2048 * MB }),
      file("unknown", { sizeBytes: undefined }),
    ];

    expect(names(applyDriveFilters(entries, filters({ size: "small" }), now))).toEqual(["tiny"]);
    expect(names(applyDriveFilters(entries, filters({ size: "medium" }), now))).toEqual(["edge-1mb", "mid"]);
    expect(names(applyDriveFilters(entries, filters({ size: "large" }), now))).toEqual(["edge-100mb", "huge"]);
  });

  it("combines filters", () => {
    const entries = [
      file("small.pdf", { sizeBytes: 100, updatedAt: daysAgo(2) }),
      file("big.pdf", { sizeBytes: 200 * MB, updatedAt: daysAgo(2) }),
      file("old.pdf", { sizeBytes: 100, updatedAt: daysAgo(60) }),
      file("small.png", { sizeBytes: 100, updatedAt: daysAgo(2) }),
    ];

    const combined = filters({ kinds: ["pdf"], modified: "week", size: "small" });

    expect(names(applyDriveFilters(entries, combined, now))).toEqual(["small.pdf"]);
  });
});
