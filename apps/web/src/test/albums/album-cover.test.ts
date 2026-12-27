import { describe, expect, it } from "vitest";

import { albumCoverId } from "../../api/albums";

describe("albumCoverId", () => {
  it("uses the chosen cover, else the first photo, else nothing", () => {
    expect(albumCoverId({ asset_ids: ["a", "b"], cover_asset_id: "b" })).toBe("b");
    expect(albumCoverId({ asset_ids: ["a", "b"], cover_asset_id: null })).toBe("a");
    expect(albumCoverId({ asset_ids: [] })).toBeNull();
  });
});
