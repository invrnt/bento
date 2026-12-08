import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import { useFolderHistory } from "../../features/drive/explorer/useFolderHistory";

function setup(initial: string | null = null) {
  const navigate = vi.fn();
  const hook = renderHook(({ folderId }) => useFolderHistory(folderId, navigate), {
    initialProps: { folderId: initial },
  });
  return { ...hook, navigate };
}

describe("useFolderHistory", () => {
  it("starts with nowhere to go", () => {
    const { result } = setup();
    expect(result.current.canBack).toBe(false);
    expect(result.current.canForward).toBe(false);
  });

  it("pushes visited folders and walks back and forward without adding entries", () => {
    const { navigate, rerender, result } = setup(null);
    rerender({ folderId: "a" });
    rerender({ folderId: "b" });
    expect(result.current.canBack).toBe(true);
    expect(result.current.canForward).toBe(false);

    act(() => result.current.back());
    expect(navigate).toHaveBeenLastCalledWith("a");
    rerender({ folderId: "a" });
    expect(result.current.canBack).toBe(true);
    expect(result.current.canForward).toBe(true);

    act(() => result.current.back());
    expect(navigate).toHaveBeenLastCalledWith(null);
    rerender({ folderId: null });
    expect(result.current.canBack).toBe(false);
    expect(result.current.canForward).toBe(true);

    act(() => result.current.forward());
    expect(navigate).toHaveBeenLastCalledWith("a");
    rerender({ folderId: "a" });
    act(() => result.current.forward());
    expect(navigate).toHaveBeenLastCalledWith("b");
    rerender({ folderId: "b" });
    expect(result.current.canForward).toBe(false);
    expect(result.current.canBack).toBe(true);
  });

  it("drops forward entries when a new folder is opened", () => {
    const { navigate, rerender, result } = setup(null);
    rerender({ folderId: "a" });
    rerender({ folderId: "b" });
    act(() => result.current.back());
    rerender({ folderId: "a" });
    expect(result.current.canForward).toBe(true);

    rerender({ folderId: "c" });
    expect(result.current.canForward).toBe(false);

    act(() => result.current.back());
    expect(navigate).toHaveBeenLastCalledWith("a");
  });

  it("does nothing past either end", () => {
    const { navigate, result } = setup("a");
    act(() => result.current.back());
    act(() => result.current.forward());
    expect(navigate).not.toHaveBeenCalled();
  });

  it("does not push when the folder id re-renders unchanged", () => {
    const { rerender, result } = setup("a");
    rerender({ folderId: "a" });
    expect(result.current.canBack).toBe(false);
  });
});
