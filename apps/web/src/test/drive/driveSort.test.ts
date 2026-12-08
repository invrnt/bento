import { describe, expect, it } from "vitest";
import type { DriveEntry } from "../../features/drive/driveModel";
import { sortDriveEntries } from "../../features/drive/explorer/driveSort";

function file(name: string, extra: Partial<DriveEntry> = {}): DriveEntry {
  return { id: name, kind: "asset", name, sizeBytes: 0, updatedAt: "2026-01-01T00:00:00Z", ...extra };
}

function folder(name: string, extra: Partial<DriveEntry> = {}): DriveEntry {
  return { id: name, itemCount: 0, kind: "folder", name, updatedAt: "2026-01-01T00:00:00Z", ...extra };
}

function names(entries: DriveEntry[]): string[] {
  return entries.map((entry) => entry.name);
}

describe("sortDriveEntries", () => {
  it("sorts by name with numeric, case-insensitive comparison and folders first", () => {
    const entries = [file("file10.txt"), folder("zeta"), file("File2.txt"), folder("Alpha"), file("file1.txt")];

    expect(names(sortDriveEntries(entries, { order: "asc", sort: "name" }))).toEqual([
      "Alpha",
      "zeta",
      "file1.txt",
      "File2.txt",
      "file10.txt",
    ]);
  });

  it("keeps folders first when the order is descending", () => {
    const entries = [file("a.txt"), folder("A"), file("b.txt"), folder("B")];

    expect(names(sortDriveEntries(entries, { order: "desc", sort: "name" }))).toEqual(["B", "A", "b.txt", "a.txt"]);
  });

  it("sorts by modified date", () => {
    const entries = [
      file("mid", { updatedAt: "2026-03-01T00:00:00Z" }),
      file("new", { updatedAt: "2026-06-01T00:00:00Z" }),
      file("old", { updatedAt: "2025-01-01T00:00:00Z" }),
    ];

    expect(names(sortDriveEntries(entries, { order: "asc", sort: "modified" }))).toEqual(["old", "mid", "new"]);
    expect(names(sortDriveEntries(entries, { order: "desc", sort: "modified" }))).toEqual(["new", "mid", "old"]);
  });

  it("sorts files by bytes and folders by item count", () => {
    const entries = [
      file("big", { sizeBytes: 5000 }),
      folder("many", { itemCount: 20 }),
      file("small", { sizeBytes: 10 }),
      folder("few", { itemCount: 2 }),
    ];

    expect(names(sortDriveEntries(entries, { order: "asc", sort: "size" }))).toEqual(["few", "many", "small", "big"]);
    expect(names(sortDriveEntries(entries, { order: "desc", sort: "size" }))).toEqual(["many", "few", "big", "small"]);
  });

  it("sorts by kind label, then by name", () => {
    const entries = [file("b.pdf"), file("z.mp4"), file("a.pdf"), file("c.jpg")];

    // Spanish labels: Imagen < PDF < Video.
    expect(names(sortDriveEntries(entries, { order: "asc", sort: "kind" }))).toEqual([
      "c.jpg",
      "a.pdf",
      "b.pdf",
      "z.mp4",
    ]);
  });

  it("is stable for equal keys and does not mutate the input", () => {
    const first = file("same", { id: "1" });
    const second = file("same", { id: "2" });
    const third = file("same", { id: "3" });
    const entries = [first, second, third];

    const sorted = sortDriveEntries(entries, { order: "desc", sort: "name" });

    expect(sorted.map((entry) => entry.id)).toEqual(["1", "2", "3"]);
    expect(sorted).not.toBe(entries);
    expect(entries).toEqual([first, second, third]);
  });
});
