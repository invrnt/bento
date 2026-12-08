import { describe, expect, it } from "vitest";

import {
  enteredCodeFieldKey,
  resolveAddDevicePhase,
  showsLiveCode,
} from "../../features/pairing/add-device/addDevicePhase";
import { reviewProblemKey, reviewStatus } from "../../features/pairing/usePairingRequests";
import { pairing } from "./pairingFixtures";

describe("resolveAddDevicePhase", () => {
  it("asks for the other device's code until a typed-code session starts", () => {
    expect(resolveAddDevicePhase("enter", false, null, null, 0)).toBe("enter-code");
    expect(resolveAddDevicePhase("enter", false, null, pairing({ state: "connected" }), 0)).toBe("connecting");
    expect(resolveAddDevicePhase("enter", false, null, pairing({ state: "completed" }), 0)).toBe("completed");
  });

  it("loads, then explains start failures", () => {
    expect(resolveAddDevicePhase("show", true, null, null, 0)).toBe("loading");
    expect(resolveAddDevicePhase("show", false, "relay_unavailable", null, 0)).toBe("relay-unavailable");
    expect(resolveAddDevicePhase("show", false, "generic", null, 0)).toBe("start-failed");
    expect(resolveAddDevicePhase("show", false, null, null, 0)).toBe("loading");
  });

  it("shows the code until it expires", () => {
    expect(resolveAddDevicePhase("show", false, null, pairing({ state: "waiting" }), 30)).toBe("code");
    expect(resolveAddDevicePhase("show", false, null, pairing({ state: "waiting" }), 0)).toBe("expired");
  });

  it("maps the session states", () => {
    const phase = (overrides: Parameters<typeof pairing>[0]) =>
      resolveAddDevicePhase("show", false, null, pairing(overrides), 30);
    expect(phase({ sas: ["🐶"], state: "awaiting_approval" })).toBe("approve");
    expect(phase({ state: "awaiting_approval" })).toBe("approving");
    expect(phase({ state: "needs_telegram_login" })).toBe("guest-login");
    expect(phase({ state: "bootstrapping" })).toBe("approving");
    expect(phase({ state: "rejected" })).toBe("rejected");
    expect(phase({ state: "cancelled" })).toBe("expired");
    expect(phase({ error: { code: "relay_unavailable", message: "" }, state: "failed" })).toBe("relay-unavailable");
    expect(phase({ error: { code: "boom", message: "" }, state: "failed" })).toBe("failed");
  });

  it("counts down only while showing a live code", () => {
    expect(showsLiveCode("show", pairing({ state: "waiting" }))).toBe(true);
    expect(showsLiveCode("show", pairing({ state: "awaiting_approval" }))).toBe(false);
    expect(showsLiveCode("enter", pairing({ state: "waiting" }))).toBe(false);
    expect(showsLiveCode("show", null)).toBe(false);
  });

  it("puts wrong and unknown typed codes under the field", () => {
    expect(enteredCodeFieldKey("wrongCode")).toBe("hostPair.enter.wrongCode");
    expect(enteredCodeFieldKey("notFound")).toBe("hostPair.enter.notFound");
    expect(enteredCodeFieldKey("network")).toBeNull();
  });
});

describe("pairing request review", () => {
  it("explains taken requests and removed devices, anything else is generic", () => {
    expect(reviewProblemKey("pairing_request_taken")).not.toBe("pairReq.failed");
    expect(reviewProblemKey("pairing_device_removed")).not.toBe("pairReq.failed");
    expect(reviewProblemKey("boom")).toBe("pairReq.failed");
  });

  it("tells done, ended and working states apart", () => {
    expect(reviewStatus("completed")).toEqual({ done: true, ended: false, working: false });
    expect(reviewStatus("rejected")).toEqual({ done: false, ended: true, working: false });
    expect(reviewStatus("approving")).toEqual({ done: false, ended: false, working: true });
    expect(reviewStatus(undefined)).toEqual({ done: false, ended: false, working: false });
  });
});
