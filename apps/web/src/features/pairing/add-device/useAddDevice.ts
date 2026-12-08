import { useCallback, useEffect, useRef, useState } from "react";
import type { ApiClient } from "../../../api/client";
import type { Pairing } from "../../../api/pairing";
import {
  addDeviceByCode,
  approvePairing,
  cancelPairing,
  hostPairing,
  rejectPairing,
  terminalPairingStates,
} from "../../../api/pairing";
import { errorCode } from "../../onboarding/apiErrors";
import { useSecondsLeft } from "../../onboarding/useNow";
import { formatPairingInput, isCompletePairingCode } from "../pairingCode";
import type { PairingProblem } from "../pairingErrors";
import { pairingProblem } from "../pairingErrors";
import { usePairingSession } from "../usePairingSession";
import type { AddDeviceMode } from "./addDevicePhase";
import { resolveAddDevicePhase, showsLiveCode } from "./addDevicePhase";

export type AddDeviceOptions = {
  client: ApiClient;
  onAdded?: () => void;
  onOpenChange: (open: boolean) => void;
  open: boolean;
  pollIntervalMs: number;
};

/**
 * Adding a device from this one: host a pairing (show a code) or join the code a new device shows,
 * then approve or reject it after the emoji check. Abandoned attempts are cancelled, never shown.
 */
export function useAddDevice({ client, onAdded, onOpenChange, open, pollIntervalMs }: AddDeviceOptions) {
  const [initial, setInitial] = useState<Pairing | null>(null);
  const [starting, setStarting] = useState(false);
  const [startError, setStartError] = useState<string | null>(null);
  const [actionError, setActionError] = useState(false);
  const [acting, setActing] = useState<"approve" | "reject" | null>(null);
  const [mode, setMode] = useState<AddDeviceMode>("show");
  const [enteredCode, setEnteredCodeValue] = useState("");
  const [adding, setAdding] = useState(false);
  const [addProblem, setAddProblem] = useState<PairingProblem | null>(null);
  // Bumped whenever a pending start/add must be abandoned (mode switch, close): its late answer is cancelled.
  const generation = useRef(0);
  const session = usePairingSession(initial, { client, pollIntervalMs });
  const pairing = session.pairing;
  const latest = useRef<Pairing | null>(null);
  latest.current = pairing;
  const notifiedAdded = useRef(false);

  const deadline = pairing?.expires_at ? new Date(pairing.expires_at).getTime() : null;
  const secondsLeft = useSecondsLeft(showsLiveCode(mode, pairing) ? deadline : null);

  const start = useCallback(async () => {
    const current = ++generation.current;
    setMode("show");
    setStarting(true);
    setStartError(null);
    setActionError(false);
    setInitial(null);
    notifiedAdded.current = false;
    try {
      const hosted = await hostPairing(client);
      if (current !== generation.current) {
        void cancelPairing(hosted.id, client).catch(() => undefined);
        return;
      }
      setInitial(hosted);
    } catch (caught) {
      if (current === generation.current) setStartError(errorCode(caught) ?? "generic");
    } finally {
      if (current === generation.current) setStarting(false);
    }
  }, [client]);

  function cancelLatest() {
    const current = latest.current;
    if (current && !terminalPairingStates.has(current.state))
      void cancelPairing(current.id, client).catch(() => undefined);
  }

  /** "¿El otro equipo muestra un código?": drop the code this device shows and ask for the other one's. */
  function enterOtherCode() {
    generation.current += 1;
    cancelLatest();
    setInitial(null);
    session.setPairing(null);
    setStarting(false);
    setStartError(null);
    setActionError(false);
    setAddProblem(null);
    setAdding(false);
    notifiedAdded.current = false;
    setMode("enter");
  }

  function setEnteredCode(value: string) {
    setEnteredCodeValue(formatPairingInput(value));
    setAddProblem(null);
  }

  async function addByCode() {
    if (!isCompletePairingCode(enteredCode) || adding) return;
    const current = ++generation.current;
    setAdding(true);
    setAddProblem(null);
    setActionError(false);
    notifiedAdded.current = false;
    try {
      const added = await addDeviceByCode(enteredCode, client);
      if (current !== generation.current) {
        void cancelPairing(added.id, client).catch(() => undefined);
        return;
      }
      setInitial(added);
    } catch (caught) {
      if (current === generation.current) setAddProblem(pairingProblem(errorCode(caught)));
    } finally {
      if (current === generation.current) setAdding(false);
    }
  }

  function retry() {
    if (mode === "show") {
      void start();
      return;
    }
    // Typed-code sessions cannot be regenerated here: the new device shows a fresh code, so ask for it again.
    generation.current += 1;
    setInitial(null);
    session.setPairing(null);
    setActionError(false);
    setAddProblem(null);
    setEnteredCodeValue("");
  }

  const startedForOpen = useRef(false);
  useEffect(() => {
    if (!open) {
      startedForOpen.current = false;
      generation.current += 1;
      setInitial(null);
      setMode("show");
      setEnteredCodeValue("");
      setAddProblem(null);
      setAdding(false);
      return;
    }
    if (startedForOpen.current) return;
    startedForOpen.current = true;
    void start();
  }, [open, start]);

  useEffect(() => {
    if (pairing?.state === "completed" && !notifiedAdded.current) {
      notifiedAdded.current = true;
      onAdded?.();
    }
  }, [onAdded, pairing?.state]);

  function close() {
    cancelLatest();
    onOpenChange(false);
  }

  async function decide(approve: boolean) {
    if (!pairing) return;
    setActing(approve ? "approve" : "reject");
    setActionError(false);
    try {
      session.setPairing(approve ? await approvePairing(pairing.id, client) : await rejectPairing(pairing.id, client));
    } catch {
      setActionError(true);
    } finally {
      setActing(null);
    }
  }

  return {
    acting,
    actionError,
    addByCode,
    adding,
    addProblem,
    close,
    decide,
    enteredCode,
    enterOtherCode,
    mode,
    pairing,
    phase: resolveAddDevicePhase(mode, starting, startError, pairing, secondsLeft),
    retry,
    secondsLeft,
    setEnteredCode,
    start,
  };
}
