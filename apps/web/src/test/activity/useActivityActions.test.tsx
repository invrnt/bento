import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AttentionItem } from "../../api/activity";
import type { WorkAttentionItem } from "../../api/work";
import { clearToasts } from "../../components/Toast";
import type { ActivityPageApi, ActivityRefreshers } from "../../features/activity/useActivityActions";
import { useActivityActions } from "../../features/activity/useActivityActions";

const pausedSummary = { headline: { eta_seconds: null, group: null, state: "paused" }, paused: true };

function api(overrides: Partial<ActivityPageApi> = {}): ActivityPageApi {
  return {
    listJobs: vi.fn().mockResolvedValue({ items: [], next_cursor: null }),
    pauseWork: vi.fn().mockResolvedValue(pausedSummary),
    resumeWork: vi.fn().mockResolvedValue({ paused: false }),
    retryJob: vi.fn().mockResolvedValue(undefined),
    syncNow: vi.fn().mockResolvedValue(undefined),
    ...overrides,
  };
}

function refreshers(): ActivityRefreshers {
  return {
    refreshActivity: vi.fn().mockResolvedValue(undefined),
    refreshWork: vi.fn().mockResolvedValue(undefined),
    replaceWork: vi.fn(),
  };
}

describe("useActivityActions", () => {
  afterEach(() => act(() => clearToasts()));

  it("pauses and resumes all work and shows the summary the API returns", async () => {
    const client = api();
    const refresh = refreshers();
    const { result } = renderHook(() => useActivityActions(client, refresh, vi.fn()));

    await act(() => result.current.togglePaused(false));
    expect(client.pauseWork).toHaveBeenCalledOnce();
    expect(refresh.replaceWork).toHaveBeenCalledWith(pausedSummary);

    await act(() => result.current.togglePaused(true));
    expect(client.resumeWork).toHaveBeenCalledOnce();
    expect(result.current.savingPause).toBe(false);
  });

  it("retries a failed file by its job and refreshes both sources", async () => {
    const client = api();
    const refresh = refreshers();
    const { result } = renderHook(() => useActivityActions(client, refresh, vi.fn()));
    const failure = { can_retry: true, group: "thumbnails", job_id: "job_9" } as WorkAttentionItem;

    await act(() => result.current.retryFailure(failure));

    expect(client.retryJob).toHaveBeenCalledWith("job_9");
    expect(refresh.refreshWork).toHaveBeenCalled();
    expect(refresh.refreshActivity).toHaveBeenCalled();
    expect(result.current.pendingItemId).toBeNull();
  });

  it("opens the route of a notice that has one, and retries the rest", async () => {
    const client = api();
    const refresh = refreshers();
    const onNavigate = vi.fn();
    const { result } = renderHook(() => useActivityActions(client, refresh, onNavigate));

    await act(() => result.current.runAttention(item({ action: "open_devices", kind: "new_device" })));
    expect(onNavigate).toHaveBeenCalledWith("/settings/devices");
    expect(client.retryJob).not.toHaveBeenCalled();

    await act(() => result.current.runAttention(item({ action: "retry", kind: "sync_error" })));
    expect(client.syncNow).toHaveBeenCalledTimes(1);

    await act(() => result.current.runAttention(item({ action: "retry", id: "job_7", kind: "worker_failed" })));
    expect(client.retryJob).toHaveBeenCalledWith("job_7");
    expect(refresh.refreshActivity).toHaveBeenCalledTimes(2);
  });

  it("opens the page of a space, and takes an ended one off the list", async () => {
    const dismissSpace = vi.fn().mockResolvedValue(undefined);
    const refresh = refreshers();
    const onNavigate = vi.fn();
    const { result } = renderHook(() => useActivityActions(api({ dismissSpace }), refresh, onNavigate));
    const params = { space_id: "spc_fam" };

    await act(() =>
      result.current.runAttention(item({ action: "open_space_trash", kind: "space_bulk_trash", params })),
    );
    expect(onNavigate).toHaveBeenCalledWith("/spaces/spc_fam/trash");

    await act(() => result.current.runAttention(item({ action: "dismiss_space", kind: "space_removed", params })));
    expect(dismissSpace).toHaveBeenCalledWith("spc_fam");
    expect(refresh.refreshActivity).toHaveBeenCalledOnce();
    expect(onNavigate).toHaveBeenCalledOnce();
  });
});

function item(overrides: Partial<AttentionItem>): AttentionItem {
  return { action: "retry", id: "item_1", kind: "sync_error", params: {}, title_key: "", ...overrides };
}
