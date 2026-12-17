import { describe, expect, it } from "vitest";

import {
  composeTakenLocal,
  estimatedSourceKey,
  formatCaptureDate,
  formatUtcOffset,
  isEstimatedCapture,
  parseTakenLocal,
  shiftDeltaMinutes,
  toDateTimeInputs,
  utcOffsetOptions,
} from "./formatCaptureDate";

describe("formatUtcOffset", () => {
  it.each([
    [-300, "GMT-5"],
    [0, "GMT"],
    [60, "GMT+1"],
    [330, "GMT+5:30"],
    [345, "GMT+5:45"],
    [-570, "GMT-9:30"],
    [840, "GMT+14"],
    [-720, "GMT-12"],
  ])("formats %i minutes as %s", (offset, expected) => {
    expect(formatUtcOffset(offset)).toBe(expected);
  });

  it("returns null when the zone is unknown", () => {
    expect(formatUtcOffset(null)).toBeNull();
    expect(formatUtcOffset(undefined)).toBeNull();
    expect(formatUtcOffset(Number.NaN)).toBeNull();
  });
});

describe("formatCaptureDate", () => {
  it("shows the lived wall time with its zone in Spanish", () => {
    const text = formatCaptureDate({ taken_local: "2024-03-12T21:30:00.000000", taken_offset_min: -300 }, "es");
    expect(text).toMatch(/^12 mar\.? 2024, 21:30 · GMT-5$/);
  });

  it("shows the lived wall time with its zone in English", () => {
    const text = formatCaptureDate({ taken_local: "2024-03-12T21:30:00.000000", taken_offset_min: 330 }, "en");
    expect(text).toBe("Mar 12, 2024, 21:30 · GMT+5:30");
  });

  it("never converts the wall time to the viewer's zone", () => {
    const text = formatCaptureDate({ taken_local: "2024-12-31T23:59:00.000000", taken_offset_min: 840 }, "en");
    expect(text).toBe("Dec 31, 2024, 23:59 · GMT+14");
  });

  it("omits the zone when the offset is unknown", () => {
    expect(formatCaptureDate({ taken_local: "2019-07-01T08:05:00", taken_offset_min: null }, "en")).toBe(
      "Jul 1, 2019, 08:05",
    );
  });

  it("falls back to taken_at in the viewer's zone", () => {
    const takenAt = "2024-03-12T12:00:00Z";
    const offset = formatUtcOffset(-new Date(takenAt).getTimezoneOffset());
    const text = formatCaptureDate({ taken_at: takenAt, taken_local: null }, "en");
    expect(text).toMatch(/^Mar 1[23], 2024, \d{2}:\d{2} · /);
    expect(text?.endsWith(` · ${offset}`)).toBe(true);
  });

  it("returns null when nothing parses", () => {
    expect(formatCaptureDate({ taken_local: "garbage" }, "en")).toBeNull();
    expect(formatCaptureDate({}, "en")).toBeNull();
  });
});

describe("estimated capture sources", () => {
  it.each([
    ["filename", "viewer.info.source.filename"],
    ["file_mtime", "viewer.info.source.fileMtime"],
    ["upload", "viewer.info.source.upload"],
  ])("treats %s as estimated", (source, key) => {
    expect(isEstimatedCapture({ date_estimated: false, taken_source: source })).toBe(true);
    expect(estimatedSourceKey(source)).toBe(key);
  });

  it.each(["user", "exif_offset", "exif_mediastore", "exif_gps", "exif_zone", "video_tag", "sidecar", "mediastore"])(
    "treats %s as a real capture date",
    (source) => {
      expect(isEstimatedCapture({ date_estimated: false, taken_source: source })).toBe(false);
    },
  );

  it("trusts the server flag and names an unknown source generically", () => {
    expect(isEstimatedCapture({ date_estimated: true, taken_source: null })).toBe(true);
    expect(estimatedSourceKey(null)).toBe("viewer.info.source.unknown");
    expect(estimatedSourceKey("something_new")).toBe("viewer.info.source.unknown");
  });
});

describe("edit helpers", () => {
  it("parses taken_local strictly", () => {
    expect(parseTakenLocal("2024-02-29T10:11:12.000000")).toEqual({
      day: 29,
      hour: 10,
      minute: 11,
      month: 2,
      second: 12,
      year: 2024,
    });
    expect(parseTakenLocal("2023-02-29T10:11:12")).toBeNull();
    expect(parseTakenLocal(null)).toBeNull();
  });

  it("prefills the dialog from taken_local and its offset", () => {
    expect(toDateTimeInputs({ taken_local: "2024-03-12T21:30:45.000000", taken_offset_min: -300 })).toEqual({
      date: "2024-03-12",
      offsetMin: -300,
      time: "21:30",
    });
  });

  it("composes the request value and rejects impossible dates", () => {
    expect(composeTakenLocal("2024-03-12", "21:30")).toBe("2024-03-12T21:30:00");
    expect(composeTakenLocal("2024-02-30", "10:00")).toBeNull();
    expect(composeTakenLocal("2024-03-12", "24:00")).toBeNull();
    expect(composeTakenLocal("", "")).toBeNull();
  });

  it("offers every 15-minute offset from GMT-12 to GMT+14", () => {
    const options = utcOffsetOptions();
    expect(options).toHaveLength(105);
    expect(options[0]).toBe(-720);
    expect(options.at(-1)).toBe(840);
    expect(options).toContain(0);
    expect(options).toContain(345);
  });

  it("signs the shift delta by direction", () => {
    expect(shiftDeltaMinutes(3, "hours", "earlier")).toBe(-180);
    expect(shiftDeltaMinutes(2, "days", "later")).toBe(2880);
    expect(shiftDeltaMinutes(-1, "hours", "later")).toBe(60);
  });
});
