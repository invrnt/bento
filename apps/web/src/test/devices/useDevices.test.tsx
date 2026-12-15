import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { Device } from "../../api/devices";
import { useDeviceRemoval, useDeviceRename, useRemovalStep } from "../../features/devices/useDevices";
import { FakeHttpError, fakeApi } from "../core/testkit";

const device = (overrides: Partial<Device>): Device => ({
  added_at: "2026-10-01T10:00:00Z",
  current: false,
  first_seen_at: null,
  id: "dev_mac",
  introduced_by: null,
  last_seen_at: null,
  name: "Portátil",
  needs_review: false,
  platform: "macos",
  removed_at: null,
  ...overrides,
});

describe("useDeviceRename", () => {
  it("closes without a request when the name does not change", async () => {
    const api = fakeApi();
    const onRenamed = vi.fn();
    const { result } = renderHook(() => useDeviceRename(api.client, device({}), onRenamed));

    act(() => result.current.startEditing());
    act(() => result.current.setName("  Portátil  "));
    await act(() => result.current.save());

    expect(result.current.editing).toBe(false);
    expect(api.calls).toHaveLength(0);
    expect(onRenamed).not.toHaveBeenCalled();
  });

  it("saves the trimmed name and reports failures", async () => {
    const api = fakeApi({ "PATCH /devices/dev_mac": device({ name: "Mac" }) });
    const onRenamed = vi.fn();
    const { result } = renderHook(() => useDeviceRename(api.client, device({}), onRenamed));

    act(() => result.current.startEditing());
    act(() => result.current.setName(" Mac "));
    await act(() => result.current.save());
    expect(api.callsTo("PATCH /devices/dev_mac")[0]?.body).toEqual({ name: "Mac" });
    expect(onRenamed).toHaveBeenCalledTimes(1);
    expect(result.current.editing).toBe(false);

    api.on("PATCH /devices/dev_mac", () => {
      throw new FakeHttpError(500, "boom");
    });
    act(() => result.current.startEditing());
    act(() => result.current.setName("Otro"));
    await act(() => result.current.save());
    expect(result.current.failed).toBe(true);
    expect(result.current.editing).toBe(true);
  });
});

describe("useDeviceRemoval", () => {
  it("excludes unticked devices and refreshes the preview when the exclusion is stale", async () => {
    const me = device({ current: true, id: "dev_me", name: "Torre" });
    const other = device({ id: "dev_other", name: "Viejo" });
    const api = fakeApi({
      "DELETE /devices/dev_mac": () => {
        throw new FakeHttpError(409, "device_exclusion_invalid");
      },
      "GET /devices/dev_mac/removal-preview": { recipients: [other, device({}), me] },
    });
    const onRemoved = vi.fn();
    const { result } = renderHook(() => useDeviceRemoval(api.client, device({}), onRemoved));

    await waitFor(() => expect(result.current.recipients.map((item) => item.id)).toEqual(["dev_me", "dev_other"]));
    act(() => result.current.toggle("dev_other", false));
    act(() => result.current.toggle("dev_me", false));
    expect(result.current.excluded).toEqual(["dev_other"]);

    await act(() => result.current.remove());
    expect(api.callsTo("DELETE /devices/dev_mac")[0]?.body).toEqual({ exclude_device_ids: ["dev_other"] });
    expect(result.current.problem).toBe("exclusionInvalid");
    expect(result.current.busy).toBe(false);
    expect(onRemoved).not.toHaveBeenCalled();
    await waitFor(() => expect(api.callsTo("GET /devices/dev_mac/removal-preview")).toHaveLength(2));
  });
});

describe("useRemovalStep", () => {
  const progress = (deviceId: string, step: string, state = "running") => ({
    removal: { device_id: deviceId, error_code: null, started_at: "", state, step, steps: [] },
  });

  it("follows the running removal of this device and ignores others", async () => {
    const api = fakeApi({ "GET /devices/removal": progress("dev_other", "recovery_kit") });
    const { rerender, result } = renderHook(({ active }) => useRemovalStep(api.client, "dev_mac", active, 5), {
      initialProps: { active: false },
    });
    expect(api.callsTo("GET /devices/removal")).toHaveLength(0);

    rerender({ active: true });
    await waitFor(() => expect(api.callsTo("GET /devices/removal").length).toBeGreaterThan(0));
    expect(result.current).toBe("keys");

    api.on("GET /devices/removal", progress("dev_mac", "grants"));
    await waitFor(() => expect(result.current).toBe("grants"));
  });
});
