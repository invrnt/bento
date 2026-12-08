import type { Pairing } from "../../../api/pairing";
import type { MessageKey } from "../../../i18n/dictionary";
import type { PairingProblem } from "../pairingErrors";
import { pairingProblem } from "../pairingErrors";

export type AddDevicePhase =
  | "loading"
  | "relay-unavailable"
  | "start-failed"
  | "code"
  | "enter-code"
  | "connecting"
  | "approve"
  | "approving"
  | "guest-login"
  | "completed"
  | "rejected"
  | "expired"
  | "failed";

/** How this device pairs: it shows its own code (default), or types the code the new device shows. */
export type AddDeviceMode = "show" | "enter";

export function resolveAddDevicePhase(
  mode: AddDeviceMode,
  starting: boolean,
  startError: string | null,
  pairing: Pairing | null,
  secondsLeft: number,
): AddDevicePhase {
  if (mode === "enter") {
    if (!pairing) return "enter-code";
    if (pairing.state === "waiting" || pairing.state === "connected") return "connecting";
  }
  if (starting) return "loading";
  if (startError) return pairingProblem(startError) === "relayUnavailable" ? "relay-unavailable" : "start-failed";
  if (!pairing) return "loading";
  switch (pairing.state) {
    case "waiting":
    case "connected":
      return secondsLeft > 0 || !pairing.expires_at ? "code" : "expired";
    case "awaiting_approval":
      return pairing.sas ? "approve" : "approving";
    case "needs_telegram_login":
      return "guest-login";
    case "approving":
    case "bootstrapping":
      return "approving";
    case "completed":
      return "completed";
    case "rejected":
      return "rejected";
    case "expired":
    case "cancelled":
      return "expired";
    default:
      return pairingProblem(pairing.error?.code) === "relayUnavailable" ? "relay-unavailable" : "failed";
  }
}

/** The code countdown only runs while this device shows a code that nobody has finished using. */
export function showsLiveCode(mode: AddDeviceMode, pairing: Pairing | null): boolean {
  return mode === "show" && pairing !== null && (pairing.state === "waiting" || pairing.state === "connected");
}

/** Typed-code problems shown under the field instead of in a callout. */
export function enteredCodeFieldKey(problem: PairingProblem | null): MessageKey | null {
  if (problem === "wrongCode") return "hostPair.enter.wrongCode";
  if (problem === "notFound") return "hostPair.enter.notFound";
  return null;
}
