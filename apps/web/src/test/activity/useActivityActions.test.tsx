import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AttentionItem } from "../../api/activity";
import type { BackupPolicy } from "../../api/backup";
import { clearToasts } from "../../components/Toast";
import type { ActivityPageApi } from "../../features/activity/useActivityActions";
import { isBatteryPause, useActivityActions } from "../../features/activity/useActivityActions";

function policy(overrides: Partial<BackupPolicy> = {}): BackupPolicy {
  return {
    bandwidth_limit_kbps: 0,
    effective_paused: false,
    on_battery: false,
    pause_on_battery: false,
    paused: false,
    ...overrides,
  };
}

function api(overrides: Partial<ActivityPageApi> = {}): ActivityPageApi {
  return {
    getBackupPolicy: vi.fn().mockResolvedValue(policy()),
    retryJob: vi.fn().mockResolvedValue(undefined),
    syncNow: vi.fn().mockResolvedValue(undefined),
    updateBackupPolicy: vi.fn().mockResolvedValue(policy({ paused: true })),
    ...overrides,
  };
}

describe("useActivityActions", () => {
  afterEach(() => act(() => clearToasts()));

  it("only calls it a battery pause when the user did not pause", () => {
    expect(isBatteryPause(policy({ effective_paused: true, on_battery: true }))).toBe(true);
    expect(isBatteryPause(policy({ effective_paused: true, on_battery: true, paused: true }))).toBe(false);
    expect(isBatteryPause(policy({ effective_paused: false, on_battery: true }))).toBe(false);
    expect(isBatteryPause(null)).toBe(false);
  });

  it("pauses backups and refreshes the activity", async () => {
    const client = api();
    const refresh = vi.fn().mockResolvedValue(undefined);
    const { result } = renderHook(() => useActivityActions(client, refresh, vi.fn()));

    await waitFor(() => expect(result.current.policy?.paused).toBe(false));
    await act(() => result.current.togglePaused());

    expect(client.updateBackupPolicy).toHaveBeenCalledWith({ paused: true });
    expect(result.current.policy?.paused).toBe(true);
    expect(refresh).toHaveBeenCalled();
    expect(result.current.savingPolicy).toBe(false);
  });

  it("opens the route of an item that has one, and retries the rest", async () => {
    const client = api();
    const refresh = vi.fn().mockResolvedValue(undefined);
    const onNavigate = vi.fn();
    const { result } = renderHook(() => useActivityActions(client, refresh, onNavigate));

    await act(() => result.current.runAttention(item({ action: "open_devices", kind: "new_device" })));
    expect(onNavigate).toHaveBeenCalledWith("/settings/devices");
    expect(client.retryJob).not.toHaveBeenCalled();

    await act(() => result.current.runAttention(item({ action: "retry", kind: "sync_error" })));
    expect(client.syncNow).toHaveBeenCalledTimes(1);

    await act(() => result.current.runAttention(item({ action: "retry", id: "job_7", kind: "upload_failed" })));
    expect(client.retryJob).toHaveBeenCalledWith("job_7");
    expect(refresh).toHaveBeenCalledTimes(2);
    expect(result.current.pendingItemId).toBeNull();
  });
});

function item(overrides: Partial<AttentionItem>): AttentionItem {
  return { action: "retry", id: "item_1", kind: "sync_error", params: {}, title_key: "", ...overrides };
}
