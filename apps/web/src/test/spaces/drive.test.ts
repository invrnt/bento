import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { DriveApi } from "../../api/drive";
import { clearToasts } from "../../components/Toast";
import type { DriveHandlersInput } from "../../features/drive/driveHandlers";
import { buildDriveHandlers } from "../../features/drive/driveHandlers";
import type { DriveEntry } from "../../features/drive/driveModel";
import { useDriveSearch } from "../../features/drive/useDriveQueries";

afterEach(() => act(() => clearToasts()));

describe("dragging among the results of every space", () => {
  const entry = (id: string, spaceId: string) => ({ id, kind: "folder", name: id, spaceId }) as unknown as DriveEntry;
  const moveItems = vi.fn(async () => undefined);
  const { entryHandlers } = buildDriveHandlers({
    albums: { albums: [] },
    api: {},
    breadcrumbs: [],
    currentSpaceId: "personal",
    isElsewhere: (candidate: DriveEntry) => candidate.spaceId !== "personal",
    mutations: { moveItems },
    quickAccess: {},
    selection: { selectedEntries: [], selectedKeys: new Set() },
    showingSearch: true,
    spaceOfFolder: (id: string) => (id === "theirs" ? "spc_fam" : "personal"),
  } as unknown as DriveHandlersInput);
  const drop = (from: DriveEntry, to: string) =>
    act(() => entryHandlers.moveInto(entryHandlers.dragItems(from), { id: to, name: to }));

  it("moves inside this space only", () => {
    drop(entry("theirs", "spc_fam"), "mine");
    drop(entry("mine", "personal"), "theirs");
    expect(moveItems).not.toHaveBeenCalled();
    drop(entry("mine", "personal"), "other");
    expect(moveItems).toHaveBeenCalledOnce();
  });
});

describe("useDriveSearch", () => {
  it("ignores the answer of an earlier search that arrives last", async () => {
    const answers: Array<(page: unknown) => void> = [];
    const api = { search: () => new Promise((resolve) => answers.push(resolve)) } as unknown as DriveApi;
    const page = (id: string) => ({ facets: [], items: [{ id }], next_cursor: null });
    const { rerender, result } = renderHook(
      ({ space }: { space?: string }) => useDriveSearch(api, null, "playa", 0, space),
      { initialProps: { space: "all" } as { space?: string } },
    );
    rerender({ space: undefined });
    await act(async () => answers[1](page("here")));
    await act(async () => answers[0](page("everywhere")));
    expect(result.current.data?.items.map((item) => item.id)).toEqual(["here"]);
  });
});
