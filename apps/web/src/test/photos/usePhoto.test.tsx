import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { usePhoto } from "../../features/photos/usePhoto";
import { mergeViewerAsset } from "../../features/photos/viewer/useViewerAsset";
import { makePhotoAsset as asset } from "./fixtures";

describe("usePhoto", () => {
  it("loads the photo and toggles its favorite flag", async () => {
    const getPhoto = vi.fn().mockResolvedValue(asset({ favorite: false }));
    const toggleFavorite = vi.fn().mockResolvedValue(asset({ favorite: true }));
    const { result } = renderHook(() => usePhoto({ getPhoto, toggleFavorite }, "asset_1"));

    expect(result.current.loadState).toBe("loading");
    await waitFor(() => expect(result.current.loadState).toBe("ready"));
    expect(getPhoto).toHaveBeenCalledWith("asset_1");

    await act(() => result.current.toggleFavorite(asset({ favorite: false })));

    expect(toggleFavorite).toHaveBeenCalledWith("asset_1", true);
    expect(result.current.asset?.favorite).toBe(true);
  });

  it("reports a failed load", async () => {
    const getPhoto = vi.fn().mockRejectedValue(new Error("gone"));
    const { result } = renderHook(() => usePhoto({ getPhoto, toggleFavorite: vi.fn() }, "asset_1"));

    await waitFor(() => expect(result.current.loadState).toBe("error"));
    expect(result.current.asset).toBeNull();
  });
});

describe("mergeViewerAsset", () => {
  it("prefers a local edit of the same asset over the prop", () => {
    const prop = asset({ rotation: 0 });
    expect(mergeViewerAsset(prop, asset({ rotation: 90 }), null).rotation).toBe(90);
    expect(mergeViewerAsset(prop, asset({ id: "other", rotation: 90 }), null)).toBe(prop);
  });

  it("adds detail-only fields from the matching GET response", () => {
    const sources = [{ device_id: "device_1" }] as unknown as ReturnType<typeof asset>["sources"];
    const merged = mergeViewerAsset(
      asset({ favorite: true }),
      null,
      asset({ favorite: false, previous_version_id: "asset_0", sources }),
    );

    expect(merged.favorite).toBe(true);
    expect(merged.previous_version_id).toBe("asset_0");
    expect(merged.sources).toBe(sources);
    const unrelated = asset({ id: "other", previous_version_id: "x" });
    expect(mergeViewerAsset(asset(), null, unrelated).previous_version_id).toBeNull();
  });
});
