import { useState } from "react";
import type { ApiClient } from "../../api/client";
import type { QrMatrix } from "../../api/qr";
import { rotateRecoveryCode, verifyRecoveryCode } from "../../api/vault";
import { errorCode } from "../onboarding/apiErrors";
import { recoveryErrorKey, recoveryQrFrom } from "./recoveryCode";

export type RotatedKit = { code: string; qr: QrMatrix | null };

export type RotateRecoveryCode = {
  rotate: () => Promise<void>;
  rotateError: boolean;
  rotating: boolean;
};

/** Issues a new recovery code (the old one stops working) and hands it to `onRotated` to show once. */
export function useRotateRecoveryCode(client: ApiClient, onRotated: (kit: RotatedKit) => void): RotateRecoveryCode {
  const [rotating, setRotating] = useState(false);
  const [rotateError, setRotateError] = useState(false);

  async function rotate() {
    setRotating(true);
    setRotateError(false);
    try {
      const result = await rotateRecoveryCode(client);
      onRotated({ code: result.recovery_code, qr: recoveryQrFrom(result) });
    } catch {
      setRotateError(true);
    } finally {
      setRotating(false);
    }
  }

  return { rotate, rotateError, rotating };
}

export type VerifyResult = "valid" | "invalid" | "checksum" | "failed";

/** Maps a failed verification to what the dialog says: a mistyped code (checksum) or a generic failure. */
export function verifyFailure(caught: unknown): VerifyResult {
  return recoveryErrorKey(errorCode(caught), "recovery.verify.failed") === "recovery.error.checksum"
    ? "checksum"
    : "failed";
}

export type VerifyRecoveryCode = {
  busy: boolean;
  reset: () => void;
  result: VerifyResult | null;
  verify: (code: string) => Promise<void>;
};

/** Checks a typed recovery code against the vault without changing anything. */
export function useVerifyRecoveryCode(client: ApiClient): VerifyRecoveryCode {
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<VerifyResult | null>(null);

  async function verify(code: string) {
    setBusy(true);
    setResult(null);
    try {
      const response = await verifyRecoveryCode(code, client);
      setResult(response.valid ? "valid" : "invalid");
    } catch (caught) {
      setResult(verifyFailure(caught));
    } finally {
      setBusy(false);
    }
  }

  return { busy, reset: () => setResult(null), result, verify };
}
