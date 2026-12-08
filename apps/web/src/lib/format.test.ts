import { afterEach, describe, expect, it, vi } from "vitest";

import { formatBytes, formatDate, formatPercent } from "./format";

// Local noon, so the calendar day is the same in every time zone the tests run in.
const noon = "2026-12-07T12:00:00";

async function loadEnglishFormat() {
  Object.defineProperty(window.navigator, "language", { configurable: true, value: "en-US" });
  vi.resetModules();
  return import("./format");
}

afterEach(() => {
  Object.defineProperty(window.navigator, "language", { configurable: true, value: "es-ES" });
  vi.resetModules();
});

describe("formatDate", () => {
  it("formats a medium date in the active locale by default", () => {
    expect(formatDate(noon)).toBe("7 dic 2026");
  });

  it("accepts other date styles", () => {
    expect(formatDate(noon, { dateStyle: "short", timeStyle: "short" })).toBe("7/12/26, 12:00");
  });

  it("returns the fallback for missing or invalid values", () => {
    expect(formatDate("")).toBe("—");
    expect(formatDate(null)).toBe("—");
    expect(formatDate("not a date", undefined, "No informado")).toBe("No informado");
  });

  it("follows the English locale", async () => {
    const english = await loadEnglishFormat();
    expect(english.formatDate(noon)).toBe("Dec 7, 2026");
    // Some ICU versions put a narrow no-break space before "PM".
    const dateTime = english.formatDate(noon, { dateStyle: "short", timeStyle: "short" }).replace(/\s/gu, " ");
    expect(dateTime).toBe("12/7/26, 12:00 PM");
  });
});

describe("formatPercent", () => {
  it("uses the Spanish sign spacing and decimal comma", () => {
    expect(formatPercent(42.5)).toBe("42,5 %");
    expect(formatPercent(100)).toBe("100 %");
  });

  it("treats non-finite values as zero", () => {
    expect(formatPercent(Number.NaN)).toBe("0 %");
  });

  it("follows the English locale", async () => {
    const english = await loadEnglishFormat();
    expect(english.formatPercent(42.5)).toBe("42.5%");
    expect(english.formatPercent(33.333, 0)).toBe("33%");
  });
});

describe("formatBytes", () => {
  it("uses the active locale's decimal separator", async () => {
    expect(formatBytes(1536)).toBe("1,5 KB");
    const english = await loadEnglishFormat();
    expect(english.formatBytes(1536)).toBe("1.5 KB");
  });
});
