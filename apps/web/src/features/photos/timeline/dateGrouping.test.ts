import { describe, expect, it } from "vitest";

import { groupDaysByMonth, localDateString, mergeTimelinePages, previousDay } from "../dateGrouping";

const a = (id: string) => ({ id });

describe("mergeTimelinePages", () => {
  it("merges a day split across two pages", () => {
    const days = mergeTimelinePages([
      {
        groups: [
          { assets: [a("1")], date: "2026-11-29" },
          { assets: [a("2"), a("3")], date: "2026-11-28" },
        ],
      },
      {
        groups: [
          { assets: [a("4")], date: "2026-11-28" },
          { assets: [a("5")], date: "2026-11-20" },
        ],
      },
    ]);

    expect(days.map((day) => [day.date, day.assets.map((asset) => asset.id)])).toEqual([
      ["2026-11-29", ["1"]],
      ["2026-11-28", ["2", "3", "4"]],
      ["2026-11-20", ["5"]],
    ]);
  });

  it("merges a day repeated after an empty group and skips repeated ids", () => {
    const days = mergeTimelinePages([
      {
        groups: [
          { assets: [a("1")], date: "2026-11-29" },
          { assets: [], date: "2026-11-28" },
        ],
      },
      { groups: [{ assets: [a("1"), a("2")], date: "2026-11-29T10:00:00" }] },
    ]);

    expect(days).toEqual([{ assets: [a("1"), a("2")], date: "2026-11-29" }]);
  });

  it("does not mutate the pages it reads", () => {
    const first = { assets: [a("1")], date: "2026-01-02" };
    mergeTimelinePages([{ groups: [first] }, { groups: [{ assets: [a("2")], date: "2026-01-02" }] }]);
    expect(first.assets).toEqual([a("1")]);
  });
});

describe("calendar helpers", () => {
  it("groups days by local month in order", () => {
    const months = groupDaysByMonth([
      { assets: [], date: "2026-03-02" },
      { assets: [], date: "2026-03-01" },
      { assets: [], date: "2026-02-28" },
    ]);
    expect(months.map((month) => [month.month, month.days.length])).toEqual([
      ["2026-03", 2],
      ["2026-02", 1],
    ]);
  });

  it("computes the previous calendar day across month and year boundaries", () => {
    expect(previousDay("2026-03-01")).toBe("2026-02-28");
    expect(previousDay("2024-03-01")).toBe("2024-02-29");
    expect(previousDay("2026-01-01")).toBe("2025-12-31");
  });

  it("uses the browser's local calendar for today", () => {
    // 23:30 local on Nov 29 stays Nov 29 whatever the UTC date is.
    expect(localDateString(new Date(2026, 10, 29, 23, 30))).toBe("2026-11-29");
  });
});
