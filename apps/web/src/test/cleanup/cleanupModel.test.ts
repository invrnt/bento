import { describe, expect, it } from "vitest";
import { normalizeCleanupReview } from "../../api/cleanup";
import {
  groupSelectionState,
  mergeSuggestions,
  monthLabel,
  shouldAnalyseMore,
  suggestedSelection,
  summarizeSelection,
  toggleAsset,
  toggleGroup,
  withoutAssets,
} from "../../features/cleanup/cleanupModel";
import { resolveRoute } from "../../routes/routeConfig";
import { burstReview, group, photo, review } from "./fixtures";

describe("cleanup model", () => {
  it("starts from the suggestion and never pre-selects a favorite", () => {
    const burst = burstReview();
    burst.groups[0].selected_asset_ids.push("fav");
    expect([...suggestedSelection(burst)].sort()).toEqual(["b", "c"]);
  });

  it("sums the space the chosen items would free", () => {
    const burst = burstReview();
    const summary = summarizeSelection(burst, new Set(["b", "c", "gone"]));
    expect(summary).toEqual({ bytes: 4_000_000, count: 2, ids: ["b", "c"] });
    expect(summarizeSelection(null, new Set(["b"]))).toEqual({ bytes: 0, count: 0, ids: [] });
  });

  it("toggles one item and whole groups without the keeper or favorites", () => {
    const burst = burstReview();
    const [only] = burst.groups;
    expect([...toggleAsset(new Set(["b"]), "b")]).toEqual([]);
    expect(groupSelectionState(only, new Set(["b"]))).toBe("some");
    const all = toggleGroup(new Set(["b"]), only);
    expect([...all].sort()).toEqual(["b", "c"]);
    expect(groupSelectionState(only, all)).toBe("all");
    expect([...toggleGroup(all, only)]).toEqual([]);
  });

  it("keeps what the person chose and suggests only for new groups", () => {
    const first = burstReview();
    const chosen = new Set(["c"]);
    const later = review("similar", [
      ...first.groups,
      group("x", [photo("x"), photo("y")], { keep_asset_id: "x", selected_asset_ids: ["y"] }),
    ]);
    expect([...mergeSuggestions(chosen, later, new Set(["a"]))].sort()).toEqual(["c", "y"]);
  });

  it("drops trashed items and similar groups left with one photo", () => {
    const burst = burstReview();
    const shots = review("screenshots", [group("2026-03", [photo("s1"), photo("s2")])]);
    expect(withoutAssets(burst, new Set(["b", "c"])).groups[0].assets.map((a) => a.id)).toEqual(["a", "fav"]);
    expect(withoutAssets(burst, new Set(["b", "c", "fav"])).groups).toEqual([]);
    const left = withoutAssets(shots, new Set(["s1"]));
    expect(left.groups[0].assets.map((a) => a.id)).toEqual(["s2"]);
    expect(left.groups[0].total_bytes).toBe(1_000_000);
  });

  it("labels months in the locale and leaves unknown keys alone", () => {
    expect(monthLabel("2026-03", "es")).toBe("marzo de 2026");
    expect(monthLabel("2026-03", "en")).toBe("March 2026");
    expect(monthLabel("unknown", "es")).toBeNull();
  });

  it("keeps analysing only while each batch makes progress", () => {
    expect(shouldAnalyseMore("similar", 10, null)).toBe(true);
    expect(shouldAnalyseMore("similar", 5, 10)).toBe(true);
    expect(shouldAnalyseMore("similar", 5, 5)).toBe(false);
    expect(shouldAnalyseMore("similar", 0, 5)).toBe(false);
    expect(shouldAnalyseMore("screenshots", 5, null)).toBe(false);
  });

  it("normalizes a partial response", () => {
    expect(normalizeCleanupReview({ groups: [{ assets: [], key: "k" }], kind: "bogus" }, "large_videos")).toEqual({
      groups: [
        { assets: [], keep_asset_id: null, key: "k", selected_asset_ids: [], selected_bytes: 0, total_bytes: 0 },
      ],
      kind: "large_videos",
      pending: 0,
      selected_bytes: 0,
      truncated: false,
    });
  });
});

describe("cleanup route", () => {
  it("is its own page, not a photo id, in Mi espacio and in a shared space", () => {
    expect(resolveRoute("/photos/cleanup").titleKey).toBe("route.cleanup.title");
    expect(resolveRoute("/spaces/spc_fam/photos/cleanup").titleKey).toBe("route.cleanup.title");
    expect(resolveRoute("/photos/asset_1").titleKey).toBe("route.photoDetail.title");
  });
});
