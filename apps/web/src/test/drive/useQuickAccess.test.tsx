import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { DriveFolder, DrivePinnedFolder, DriveQuickAccess } from "../../api/drive";
import { pinPosition, useQuickAccess } from "../../features/drive/explorer/useQuickAccess";
import { explorerApiFakes } from "./explorerApiFakes";

function folder(id: string, position: number | null): DriveFolder {
  return {
    created_at: "2026-01-01T00:00:00Z",
    id,
    name: id.toUpperCase(),
    parent_id: null,
    pin_position: position,
    updated_at: "2026-01-01T00:00:00Z",
  };
}

function pinnedEntry(id: string, position: number): DrivePinnedFolder {
  return { folder: folder(id, position), item_count: 3 };
}

function quickAccess(pinned: DrivePinnedFolder[]): DriveQuickAccess {
  return { pinned, recent: [], starred: [] };
}

/** Fakes backed by a small server state, so background refreshes return what the pins wrote. */
function setup(initial: DriveQuickAccess) {
  const api = explorerApiFakes();
  let server = structuredClone(initial);
  vi.mocked(api.quickAccess).mockImplementation(async () => structuredClone(server));
  vi.mocked(api.pinFolder).mockImplementation(async ({ folderId, position }) => {
    const existing = server.pinned.find((entry) => entry.folder.id === folderId)?.folder;
    const saved = { ...folder(folderId, null), ...existing, pin_position: position ?? 1 };
    const pinned = [...server.pinned.filter((entry) => entry.folder.id !== folderId), { folder: saved, item_count: 0 }];
    pinned.sort((a, b) => (a.folder.pin_position ?? 0) - (b.folder.pin_position ?? 0));
    server = { ...server, pinned };
    return saved;
  });
  vi.mocked(api.unpinFolder).mockImplementation(async (folderId) => {
    server = { ...server, pinned: server.pinned.filter((entry) => entry.folder.id !== folderId) };
    return folder(folderId, null);
  });
  const hook = renderHook(({ reloadKey }) => useQuickAccess(api, reloadKey), { initialProps: { reloadKey: 0 } });
  return { api, ...hook };
}

const ids = (data: DriveQuickAccess | null) => data?.pinned.map((entry) => entry.folder.id);

describe("pinPosition", () => {
  const pinned = [pinnedEntry("a", 1), pinnedEntry("b", 2), pinnedEntry("c", 4)];

  it("places a folder at the end, first, or between its neighbours", () => {
    expect(pinPosition(pinned, "x", null)).toBe(5);
    expect(pinPosition(pinned, "x", "a")).toBe(0);
    expect(pinPosition(pinned, "x", "c")).toBe(3);
    expect(pinPosition([], "x", null)).toBe(1);
  });

  it("ignores the folder's own slot when reordering", () => {
    expect(pinPosition(pinned, "c", "b")).toBe(1.5);
    expect(pinPosition(pinned, "a", null)).toBe(5);
  });
});

describe("useQuickAccess", () => {
  it("loads on mount and when reloadKey changes", async () => {
    const { api, rerender, result } = setup(quickAccess([pinnedEntry("a", 1)]));

    expect(result.current.loading).toBe(true);
    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(ids(result.current.data)).toEqual(["a"]);
    expect(result.current.isPinned("a")).toBe(true);
    expect(result.current.isPinned("b")).toBe(false);

    rerender({ reloadKey: 1 });
    await waitFor(() => expect(api.quickAccess).toHaveBeenCalledTimes(2));
  });

  it("exposes errors and recovers on refetch", async () => {
    const api = explorerApiFakes();
    vi.mocked(api.quickAccess).mockRejectedValueOnce(new Error("offline")).mockResolvedValue(quickAccess([]));
    const { result } = renderHook(() => useQuickAccess(api, 0));

    await waitFor(() => expect(result.current.error?.message).toBe("offline"));
    await act(() => result.current.refetch());
    expect(result.current.error).toBeNull();
    expect(result.current.data).toEqual(quickAccess([]));
  });

  it("pins optimistically before a folder and sends the midpoint", async () => {
    const { api, result } = setup(quickAccess([pinnedEntry("a", 1), pinnedEntry("b", 2)]));
    await waitFor(() => expect(result.current.data).not.toBeNull());

    let pending: Promise<void> = Promise.resolve();
    act(() => {
      pending = result.current.pin({ id: "x", name: "X" }, "b");
    });
    expect(ids(result.current.data)).toEqual(["a", "x", "b"]);
    await act(() => pending);

    expect(api.pinFolder).toHaveBeenCalledWith({ folderId: "x", position: 1.5 });
    expect(ids(result.current.data)).toEqual(["a", "x", "b"]);
  });

  it("pins at the end and reorders an already pinned folder", async () => {
    const { api, result } = setup(quickAccess([pinnedEntry("a", 1), pinnedEntry("b", 2), pinnedEntry("c", 3)]));
    await waitFor(() => expect(result.current.data).not.toBeNull());

    await act(() => result.current.pin({ id: "x", name: "X" }));
    expect(api.pinFolder).toHaveBeenLastCalledWith({ folderId: "x", position: 4 });
    await waitFor(() => expect(ids(result.current.data)).toEqual(["a", "b", "c", "x"]));

    await act(() => result.current.pin({ id: "c", name: "C" }, "a"));
    expect(api.pinFolder).toHaveBeenLastCalledWith({ folderId: "c", position: 0 });
    expect(ids(result.current.data)?.slice(0, 3)).toEqual(["c", "a", "b"]);
  });

  it("skips a reorder that would not move the folder", async () => {
    const { api, result } = setup(quickAccess([pinnedEntry("a", 1), pinnedEntry("b", 2)]));
    await waitFor(() => expect(result.current.data).not.toBeNull());

    await act(() => result.current.pin({ id: "a", name: "A" }, "b"));
    await act(() => result.current.pin({ id: "b", name: "B" }));
    await act(() => result.current.pin({ id: "a", name: "A" }, "a"));

    expect(api.pinFolder).not.toHaveBeenCalled();
  });

  it("keeps back-to-back pins in order", async () => {
    const { api, result } = setup(quickAccess([pinnedEntry("a", 1)]));
    await waitFor(() => expect(result.current.data).not.toBeNull());

    await act(async () => {
      await result.current.pin({ id: "x", name: "X" }, "a");
      await result.current.pin({ id: "y", name: "Y" }, "a");
    });

    expect(api.pinFolder).toHaveBeenNthCalledWith(1, { folderId: "x", position: 0 });
    expect(api.pinFolder).toHaveBeenNthCalledWith(2, { folderId: "y", position: 0.5 });
  });

  it("rolls back a failed pin and rethrows", async () => {
    const { api, result } = setup(quickAccess([pinnedEntry("a", 1), pinnedEntry("b", 2)]));
    await waitFor(() => expect(result.current.data).not.toBeNull());
    vi.mocked(api.pinFolder).mockRejectedValue(new Error("nope"));

    await act(async () => {
      await expect(result.current.pin({ id: "x", name: "X" }, "b")).rejects.toThrow("nope");
    });
    expect(ids(result.current.data)).toEqual(["a", "b"]);

    await act(async () => {
      await expect(result.current.pin({ id: "b", name: "B" }, "a")).rejects.toThrow("nope");
    });
    expect(ids(result.current.data)).toEqual(["a", "b"]);
    expect(result.current.data?.pinned[1].folder.pin_position).toBe(2);
  });

  it("unpins optimistically and restores the pin when it fails", async () => {
    const { api, result } = setup(quickAccess([pinnedEntry("a", 1), pinnedEntry("b", 2)]));
    await waitFor(() => expect(result.current.data).not.toBeNull());

    await act(() => result.current.unpin("a"));
    expect(api.unpinFolder).toHaveBeenCalledWith("a");
    expect(ids(result.current.data)).toEqual(["b"]);

    vi.mocked(api.unpinFolder).mockRejectedValue(new Error("nope"));
    await act(async () => {
      await expect(result.current.unpin("b")).rejects.toThrow("nope");
    });
    expect(ids(result.current.data)).toEqual(["b"]);
    expect(result.current.isPinned("b")).toBe(true);
  });
});
