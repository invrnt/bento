import { describe, expect, it } from "vitest";

import {
  firstJoinStep,
  isCodeFieldProblem,
  reachedBootstrap,
  retryStep,
  shownCodeScanned,
  stepAfterSignIn,
} from "../../features/pairing/join/joinFlow";
import { pairing } from "./pairingFixtures";

describe("joinFlow", () => {
  it("opens on the requested step, typing a prefilled code instead of showing one", () => {
    expect(firstJoinStep(true, "show", "")).toBe("already");
    expect(firstJoinStep(false, "show", "")).toBe("show");
    expect(firstJoinStep(false, "show", "ABCD")).toBe("code");
    expect(firstJoinStep(false, "removed", "ABCD")).toBe("removed");
  });

  it("sends a signed-in device where its vault state says", () => {
    expect(stepAfterSignIn("no_vault")).toBe("no-vault");
    expect(stepAfterSignIn("ready")).toBe("done");
    expect(stepAfterSignIn("bootstrapping")).toBe("bootstrap");
    expect(stepAfterSignIn("locked")).toBe("choose");
    expect(stepAfterSignIn(null)).toBe("choose");
  });

  it("moves to bootstrap only from the pairing step once the keys arrived", () => {
    expect(reachedBootstrap("pairing", pairing({ state: "bootstrapping" }))).toBe(true);
    expect(reachedBootstrap("pairing", pairing({ state: "completed" }))).toBe(true);
    expect(reachedBootstrap("pairing", pairing({ state: "approving" }))).toBe(false);
    expect(reachedBootstrap("show", pairing({ state: "completed" }))).toBe(false);
    expect(reachedBootstrap("pairing", null)).toBe(false);
  });

  it("leaves the shown code once the current session stops waiting", () => {
    expect(shownCodeScanned("show", pairing({ state: "connected" }), "pr_1")).toBe(true);
    expect(shownCodeScanned("show", pairing({ state: "waiting" }), "pr_1")).toBe(false);
    // The previous session, still held for one render after a regenerate.
    expect(shownCodeScanned("show", pairing({ state: "connected" }), "pr_2")).toBe(false);
    expect(shownCodeScanned("code", pairing({ state: "connected" }), "pr_1")).toBe(false);
  });

  it("retries the way the pairing started", () => {
    expect(retryStep("telegram", "show")).toBe("choose");
    expect(retryStep("relay", "show")).toBe("show");
    expect(retryStep("relay", "join")).toBe("code");
    expect(retryStep("relay", "phone")).toBe("phone");
  });

  it("shows wrong and unknown codes under the field", () => {
    expect(isCodeFieldProblem("wrongCode")).toBe(true);
    expect(isCodeFieldProblem("notFound")).toBe(true);
    expect(isCodeFieldProblem("relayUnavailable")).toBe(false);
    expect(isCodeFieldProblem(null)).toBe(false);
  });
});
