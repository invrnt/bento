import { useEffect, useRef, useState } from "react";
import type { ApiClient } from "../../api/client";
import type { Pairing, PairingRequest } from "../../api/pairing";
import {
  approvePairingRequest,
  listPairingRequests,
  rejectPairingRequest,
  reviewPairingRequest,
} from "../../api/pairing";
import type { MessageKey } from "../../i18n/dictionary";
import { usePolledResource } from "../../lib/usePolledResource";
import { errorCode } from "../onboarding/apiErrors";
import { pairingProblem, pairingProblemKeys } from "./pairingErrors";
import { usePairingSession } from "./usePairingSession";

/** Pending Sync-channel join requests, minus the ones dismissed ("Más tarde") in this session. */
export function usePairingRequests(client: ApiClient, pollIntervalMs: number) {
  const requests = usePolledResource(() => listPairingRequests(client), pollIntervalMs);
  const [dismissed, setDismissed] = useState<ReadonlySet<string>>(() => new Set());
  const pending = (requests.data?.items ?? []).filter((item) => !dismissed.has(item.id));

  function dismiss(id: string) {
    setDismissed((current) => new Set([...current, id]));
  }

  return { dismiss, next: pending[0] as PairingRequest | undefined, refresh: requests.refresh };
}

/** Review outcomes worth explaining; anything else keeps the generic "try again". */
export function reviewProblemKey(code: string | null | undefined): MessageKey {
  const problem = pairingProblem(code);
  return problem === "requestTaken" || problem === "deviceRemoved" || problem === "numberMismatch"
    ? pairingProblemKeys[problem]
    : "pairReq.failed";
}

/** Where a reviewed request stands, from its pairing state. */
export function reviewStatus(state: Pairing["state"] | undefined) {
  return {
    done: state === "completed",
    ended: state === "failed" || state === "expired" || state === "cancelled" || state === "rejected",
    working: state === "approving" || state === "bootstrapping" || state === "needs_telegram_login",
  };
}

/** Reviewing a request: offer once, then approve (with the picked number, if asked) or reject it. */
export function usePairingRequestReview(
  client: ApiClient,
  request: PairingRequest,
  pollIntervalMs: number,
  onRejected: () => void,
) {
  const [initial, setInitial] = useState<Pairing | null>(null);
  const [loading, setLoading] = useState(true);
  const [failure, setFailure] = useState<MessageKey | null>(null);
  const [acting, setActing] = useState<"approve" | "reject" | null>(null);
  const session = usePairingSession(initial, { client, pollIntervalMs });
  const reviewedFor = useRef<string | null>(null);

  useEffect(() => {
    // Reviewing posts an offer to the other device: do it once per request.
    if (reviewedFor.current === request.id) return;
    reviewedFor.current = request.id;
    reviewPairingRequest(request.id, client)
      .then(setInitial)
      .catch((caught: unknown) => setFailure(reviewProblemKey(errorCode(caught))))
      .finally(() => setLoading(false));
  }, [client, request.id]);

  /** `number`: the one the person tapped, when the review asks to pick the new device's number. */
  async function decide(approve: boolean, number?: number) {
    setActing(approve ? "approve" : "reject");
    setFailure(null);
    try {
      const result = approve
        ? await approvePairingRequest(request.id, client, number)
        : await rejectPairingRequest(request.id, client);
      session.setPairing(result);
      if (!approve) onRejected();
    } catch (caught) {
      setFailure(reviewProblemKey(errorCode(caught)));
    } finally {
      setActing(null);
    }
  }

  return { acting, decide, failure, loading, pairing: session.pairing };
}
