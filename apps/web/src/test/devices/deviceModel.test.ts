import { describe, expect, it } from "vitest";

import type { Device, DeviceRemoval } from "../../api/devices";
import {
  activeDevices,
  alsoRemovedCount,
  excludedRecipientIds,
  hasCloudVault,
  needsReview,
  otherDevices,
  removalRecipients,
  removalStepState,
  renamedName,
  toggleKept,
} from "../../features/devices/deviceModel";

const device = (overrides: Partial<Device>): Device => ({
  added_at: "2026-10-01T10:00:00Z",
  current: false,
  first_seen_at: null,
  id: "dev_1",
  introduced_by: null,
  last_seen_at: null,
  name: "Equipo",
  needs_review: false,
  platform: "linux",
  removed_at: null,
  ...overrides,
});

describe("deviceModel", () => {
  it("treats ready and bootstrapping vaults as cloud", () => {
    expect(hasCloudVault({ state: "ready" })).toBe(true);
    expect(hasCloudVault({ state: "bootstrapping" })).toBe(true);
    expect(hasCloudVault({ state: "locked" })).toBe(false);
    expect(hasCloudVault(null)).toBe(false);
  });

  it("never asks to review this device", () => {
    expect(needsReview(device({ needs_review: true }))).toBe(true);
    expect(needsReview(device({ current: true, needs_review: true }))).toBe(false);
  });

  it("lists active devices: this one, then new ones, then most recently seen", () => {
    const items = activeDevices([
      device({ id: "old", last_seen_at: "2026-10-01T10:00:00Z" }),
      device({ id: "gone", removed_at: "2026-10-02T10:00:00Z" }),
      device({ id: "recent", last_seen_at: "2026-10-05T10:00:00Z" }),
      device({ id: "new", needs_review: true }),
      device({ current: true, id: "me" }),
    ]);
    expect(items.map((item) => item.id)).toEqual(["me", "new", "recent", "old"]);
  });

  it("offers recipients without the removed device, this device first", () => {
    const recipients = removalRecipients(
      [
        device({ id: "other" }),
        device({ id: "target" }),
        device({ id: "new", needs_review: true }),
        device({ id: "gone", removed_at: "2026-10-02T10:00:00Z" }),
        device({ current: true, id: "me" }),
      ],
      "target",
    );
    expect(recipients.map((item) => item.id)).toEqual(["me", "new", "other"]);
  });

  it("excludes only unticked devices still offered, never this device", () => {
    const recipients = [device({ current: true, id: "me" }), device({ id: "a" }), device({ id: "b" })];
    expect(excludedRecipientIds(recipients, new Set(["me", "b", "stale"]))).toEqual(["b"]);
  });

  it("toggles a kept device without mutating the previous set", () => {
    const before = new Set(["a"]);
    const after = toggleKept(before, "b", false);
    expect([...after].sort()).toEqual(["a", "b"]);
    expect([...toggleKept(after, "a", true)]).toEqual(["b"]);
    expect([...before]).toEqual(["a"]);
  });

  it("counts the devices removed together with the chosen one", () => {
    const removal = {
      device: device({ id: "target" }),
      recovery_code: "x",
      removed_device_ids: ["target", "a", "b"],
      telegram_session_closed: true,
    } satisfies DeviceRemoval;
    expect(alsoRemovedCount(removal)).toBe(2);
    expect(alsoRemovedCount(null)).toBe(0);
  });

  it("saves a rename only when the trimmed name changes", () => {
    expect(renamedName("  Torre ", "Torre")).toBeNull();
    expect(renamedName("   ", "Torre")).toBeNull();
    expect(renamedName(" Torre 2 ", "Torre")).toBe("Torre 2");
  });
});

describe("removal steps", () => {
  it("marks earlier steps done, the current one running and the rest pending", () => {
    expect(["keys", "grants", "recovery_kit"].map((step) => removalStepState(step as never, "grants"))).toEqual([
      "done",
      "running",
      "pending",
    ]);
  });

  it("never offers this device as one to remove too", () => {
    const me = { current: true, id: "dev_me" } as Device;
    const other = { current: false, id: "dev_other" } as Device;
    expect(otherDevices([me, other])).toEqual([other]);
  });
});
