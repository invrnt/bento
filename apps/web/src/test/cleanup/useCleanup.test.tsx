import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useCleanup } from "../../features/cleanup/useCleanup";
import { burstReview, group, makeCleanupApi, photo, review } from "./fixtures";

describe("useCleanup", () => {
  it("loads the review with its suggestion and moves the choice to the trash", async () => {
    const api = makeCleanupApi({ getReview: vi.fn().mockResolvedValue(burstReview()) });
    const { result } = renderHook(() => useCleanup({ api, kind: "similar" }));

    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(api.getReview).toHaveBeenCalledWith("similar");
    expect(result.current.summary.count).toBe(2);
    expect(result.current.summary.bytes).toBe(4_000_000);

    act(() => result.current.toggleAsset("c"));
    expect(result.current.summary.ids).toEqual(["b"]);

    let moved = 0;
    await act(async () => {
      moved = await result.current.moveToTrash();
    });
    expect(moved).toBe(1);
    expect(api.moveToTrash).toHaveBeenCalledWith(["b"]);
    expect(result.current.review?.groups[0].assets.map((asset) => asset.id)).toEqual(["a", "c", "fav"]);
    expect(result.current.summary.count).toBe(0);
  });

  it("asks again while thumbnails are being analysed and stops when a batch makes no progress", async () => {
    const getReview = vi
      .fn()
      .mockResolvedValueOnce(review("similar", [], { pending: 20 }))
      .mockResolvedValueOnce(
        review("similar", [group("x", [photo("x"), photo("y")], { keep_asset_id: "x", selected_asset_ids: ["y"] })], {
          pending: 3,
        }),
      )
      .mockResolvedValue(review("similar", [], { pending: 3 }));
    const api = makeCleanupApi({ getReview });
    const { result } = renderHook(() => useCleanup({ analyseDelayMs: 1, api, kind: "similar" }));

    await waitFor(() => expect(getReview).toHaveBeenCalledTimes(3));
    await waitFor(() => expect(result.current.analysing).toBe(false));
    expect(getReview).toHaveBeenCalledTimes(3);
    expect(result.current.review?.pending).toBe(3);
    // The suggestion of the group seen in the second batch stays chosen (it is no longer in the review).
    expect(result.current.selection.has("y")).toBe(true);
  });

  it("reports a failed load and retries", async () => {
    const getReview = vi.fn().mockRejectedValueOnce(new Error("down")).mockResolvedValue(review("screenshots", []));
    const api = makeCleanupApi({ getReview });
    const { result } = renderHook(() => useCleanup({ api, kind: "screenshots" }));

    await waitFor(() => expect(result.current.error).toBe(true));
    act(() => result.current.reload());
    await waitFor(() => expect(result.current.review?.groups).toEqual([]));
    expect(result.current.error).toBe(false);
  });
});
