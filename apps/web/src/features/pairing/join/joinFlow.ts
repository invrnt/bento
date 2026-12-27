import type { Pairing } from "../../../api/pairing";
import type { VaultState } from "../../../api/vault";
import type { PairingProblem } from "../pairingErrors";

export type JoinStep =
  | "code"
  | "show"
  | "phone"
  | "pairing"
  | "signin"
  | "choose"
  | "recovery"
  | "no-vault"
  | "bootstrap"
  | "already"
  | "removed";

/** `show` (desktop default) shows a code to scan; a prefilled code opens `code` instead. */
export function firstJoinStep(alreadyMember: boolean, initialStep: JoinStep, initialCode: string): JoinStep {
  if (alreadyMember) return "already";
  return initialStep === "show" && initialCode ? "code" : initialStep;
}

/** Where a signed-in device goes next, from its vault state; `done` opens the app. */
export function stepAfterSignIn(state: VaultState | null): JoinStep | "done" {
  if (state === "no_vault") return "no-vault";
  if (state === "ready") return "done";
  if (state === "bootstrapping") return "bootstrap";
  return "choose";
}

/** The pairing already handed the keys over: from here the device downloads its vault. */
export function reachedBootstrap(step: JoinStep, pairing: Pairing | null): boolean {
  return step === "pairing" && (pairing?.state === "bootstrapping" || pairing?.state === "completed");
}

/** Once the phone scanned the shown code the session moves on, exactly like joining with a typed code. */
export function shownCodeScanned(step: JoinStep, pairing: Pairing | null, startedId: string | null): boolean {
  return step === "show" && pairing !== null && pairing.id === startedId && pairing.state !== "waiting";
}

/** How this device started pairing: typed code, shown code, or "sign in with my phone". */
export type JoinMode = "join" | "show" | "phone";

/** Retrying a failed pairing goes back to how it started: Telegram request, phone number, shown or typed code. */
export function retryStep(transport: Pairing["transport"], mode: JoinMode): "choose" | "phone" | "show" | "code" {
  if (transport === "telegram") return "choose";
  if (mode === "phone") return "phone";
  return mode === "show" ? "show" : "code";
}

/** Problems that belong under the code field instead of in a callout. */
export function isCodeFieldProblem(problem: PairingProblem | null): problem is "wrongCode" | "notFound" {
  return problem === "wrongCode" || problem === "notFound";
}
