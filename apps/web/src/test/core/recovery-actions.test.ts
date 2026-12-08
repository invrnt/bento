import { describe, expect, it } from "vitest";
import { ApiError } from "../../api/client";
import { verifyFailure } from "../../features/recovery/useRecoveryActions";

describe("verifyFailure", () => {
  it("calls a malformed code a checksum error", () => {
    const caught = new ApiError("Bad", 422, { error: { code: "recovery_code_checksum", message: "" } });
    expect(verifyFailure(caught)).toBe("checksum");
  });

  it("treats anything else as a generic failure", () => {
    expect(verifyFailure(new TypeError("offline"))).toBe("failed");
    expect(verifyFailure(new ApiError("Down", 503, null))).toBe("failed");
  });
});
