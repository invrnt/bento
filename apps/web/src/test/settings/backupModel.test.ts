import { describe, expect, it } from "vitest";

import type { BackupSource, BackupSuggestion } from "../../api/backup";
import { quickAddSuggestions, sourceProgress, speedOptions } from "../../features/settings/backup/backupModel";
import { failedOcrAddon, isAddonWorking, ocrOnValue } from "../../features/settings/smart-search/useOcrAddon";

const suggestion = (path: string, recommended = false): BackupSuggestion => ({
  kind: "pictures",
  label: path,
  path,
  recommended,
});

describe("backupModel", () => {
  it("suggests folders not backed up yet, recommended first", () => {
    const sources = [{ path: "/home/ana/Fotos" }] as BackupSource[];
    const result = quickAddSuggestions(
      [suggestion("/home/ana/Fotos", true), suggestion("/home/ana/Docs"), suggestion("/home/ana/Desktop", true)],
      sources,
    );
    expect(result.map((item) => item.path)).toEqual(["/home/ana/Desktop", "/home/ana/Docs"]);
  });

  it("adds the saved speed limit when it is not a preset", () => {
    expect(speedOptions(5_000, true)).toHaveLength(4);
    const custom = speedOptions(2_500, true);
    expect(custom).toHaveLength(5);
    expect(custom[4].value).toBe("2500");
    expect(custom[4].label).toContain("Mbit/s");
    expect(speedOptions(2_500, false)).toHaveLength(4);
  });

  it("reports progress only when the total is known", () => {
    expect(sourceProgress({ files_done: 5, files_total: 20 })).toBe(25);
    expect(sourceProgress({ files_done: 5, files_total: 0 })).toBe(0);
  });
});

describe("OCR add-on", () => {
  it("keeps a non-default provider that was already on", () => {
    expect(ocrOnValue("mock")).toBe("mock");
    expect(ocrOnValue("disabled")).toBe("rapidocr");
    expect(ocrOnValue(undefined)).toBe("rapidocr");
  });

  it("is busy while downloading or verifying", () => {
    expect(isAddonWorking(failedOcrAddon(null))).toBe(false);
    expect(isAddonWorking({ ...failedOcrAddon(null), state: "downloading" })).toBe(true);
    expect(isAddonWorking(null)).toBe(false);
  });

  it("keeps the reached progress when the install fails", () => {
    const failed = failedOcrAddon({ ...failedOcrAddon(null), bytes_done: 10, bytes_total: 40, state: "downloading" });
    expect(failed).toMatchObject({ bytes_done: 10, bytes_total: 40, error: "download_failed", state: "error" });
  });
});
