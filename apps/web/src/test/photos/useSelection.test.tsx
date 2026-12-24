import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { PhotosApi } from "../../api/photos";
import type { TimelineFilter } from "../../features/photos/timeline/types";
import { useSelection } from "../../features/photos/timeline/useSelection";

type Token = Awaited<ReturnType<PhotosApi["createSelection"]>>;

function setUp() {
  const answers: Array<() => void> = [];
  const createSelection = vi.fn<PhotosApi["createSelection"]>(
    () =>
      new Promise((resolve) => {
        const token = { count: 9_000, selection_id: `sel_${answers.length + 1}` } as Token;
        answers.push(() => resolve(token));
      }),
  );
  const api = { createSelection } as unknown as PhotosApi;
  const hook = renderHook(({ filter }) => useSelection(api, filter, ["a"]), {
    initialProps: { filter: "all" as TimelineFilter },
  });
  return { answers, hook };
}

describe("useSelection", () => {
  it("ignores the whole selection of a filter that was left", async () => {
    const { answers, hook } = setUp();
    act(() => void hook.result.current.selectAll());
    hook.rerender({ filter: "favorites" });
    await act(async () => answers[0]());
    expect(hook.result.current.state.all).toBeNull();

    act(() => void hook.result.current.selectAll());
    await act(async () => answers[1]());
    expect(hook.result.current.state.all).toMatchObject({ selection_id: "sel_2" });
  });

  it("ignores one that arrives after the selection was cleared, as a search does", async () => {
    const { answers, hook } = setUp();
    act(() => void hook.result.current.selectAll());
    act(() => hook.result.current.clear());
    await act(async () => answers[0]());
    expect(hook.result.current.state.all).toBeNull();
  });
});
