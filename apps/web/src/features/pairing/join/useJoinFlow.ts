import { useEffect, useRef, useState } from "react";
import type { ApiClient } from "../../../api/client";
import type { Pairing } from "../../../api/pairing";
import {
  cancelPairing,
  confirmPairing,
  joinPairing,
  requestPairingViaTelegram,
  showPairingCode,
  signInWithPhone,
  terminalPairingStates,
} from "../../../api/pairing";
import { getVault, unlockVault } from "../../../api/vault";
import { t } from "../../../i18n/dictionary";
import { errorCode } from "../../onboarding/apiErrors";
import { recoveryErrorKey } from "../../recovery/recoveryCode";
import { formatPairingInput, isCompletePairingCode } from "../pairingCode";
import type { PairingProblem } from "../pairingErrors";
import { pairingProblem } from "../pairingErrors";
import { usePairingSession } from "../usePairingSession";
import type { JoinMode, JoinStep } from "./joinFlow";
import { firstJoinStep, reachedBootstrap, retryStep, shownCodeScanned, stepAfterSignIn } from "./joinFlow";

/** Sign-in with only the Telegram number, through relay mailboxes. Off: the engine has it off too. */
const PHONE_MAILBOX_SIGN_IN = false;

export type JoinFlowOptions = {
  alreadyMember: boolean;
  client: ApiClient;
  initialCode: string;
  initialStep: JoinStep;
  onDone: () => void;
  pollIntervalMs: number;
};

/** The join state machine: typed code, shown code, Telegram request, recovery kit, emoji check and bootstrap. */
export function useJoinFlow({
  alreadyMember,
  client,
  initialCode,
  initialStep,
  onDone,
  pollIntervalMs,
}: JoinFlowOptions) {
  const [step, setStep] = useState<JoinStep>(() => firstJoinStep(alreadyMember, initialStep, initialCode));
  const [code, setCodeValue] = useState(() => formatPairingInput(initialCode));
  const [joining, setJoining] = useState(false);
  const [joinProblem, setJoinProblem] = useState<PairingProblem | null>(null);
  const [requesting, setRequesting] = useState(false);
  const [requestProblem, setRequestProblem] = useState<PairingProblem | null>(null);
  const [unlocking, setUnlocking] = useState(false);
  const [unlockError, setUnlockError] = useState<string | null>(null);
  const [checkingVault, setCheckingVault] = useState(false);
  const [started, setStarted] = useState<Pairing | null>(null);
  const [confirming, setConfirming] = useState(false);
  const [confirmFailed, setConfirmFailed] = useState(false);
  const [mismatch, setMismatch] = useState(false);
  const [recoveryReturn, setRecoveryReturn] = useState<JoinStep>("choose");
  // Without a relay mailbox: once Telegram is connected here, ask the other devices right away (no extra choice).
  const [phoneApproval, setPhoneApproval] = useState(false);
  const [phoneSending, setPhoneSending] = useState(false);
  const [phoneProblem, setPhoneProblem] = useState<PairingProblem | null>(null);
  // "show": this device shows a code that the phone scans; retrying regenerates it instead of asking for a code.
  const [mode, setMode] = useState<JoinMode>("join");
  const [showing, setShowing] = useState(false);
  const [showProblem, setShowProblem] = useState<PairingProblem | null>(null);
  const showRequest = useRef(0);
  const session = usePairingSession(started, { client, pollIntervalMs });
  const pairing = session.pairing;

  useEffect(() => {
    if (initialCode) setCodeValue(formatPairingInput(initialCode));
  }, [initialCode]);

  useEffect(() => {
    if (reachedBootstrap(step, pairing)) setStep("bootstrap");
  }, [pairing, step]);

  useEffect(() => {
    if (shownCodeScanned(step, pairing, started?.id ?? null)) setStep("pairing");
  }, [pairing, started, step]);

  function setCode(value: string) {
    setCodeValue(formatPairingInput(value));
    setJoinProblem(null);
  }

  async function join() {
    if (!isCompletePairingCode(code) || joining) return;
    setJoining(true);
    setJoinProblem(null);
    try {
      setStarted(await joinPairing(code, client));
      setMode("join");
      setStep("pairing");
    } catch (caught) {
      setJoinProblem(pairingProblem(errorCode(caught)));
    } finally {
      setJoining(false);
    }
  }

  /** Opens a room and shows its code; a late answer from an abandoned attempt is cancelled, never shown. */
  async function showCode() {
    const request = ++showRequest.current;
    setMode("show");
    setStarted(null);
    setMismatch(false);
    setConfirmFailed(false);
    setShowProblem(null);
    setShowing(true);
    setStep("show");
    try {
      const shown = await showPairingCode(client);
      if (request !== showRequest.current) {
        void cancelPairing(shown.id, client).catch(() => undefined);
        return;
      }
      setStarted(shown);
    } catch (caught) {
      if (request === showRequest.current) setShowProblem(pairingProblem(errorCode(caught)));
    } finally {
      if (request === showRequest.current) setShowing(false);
    }
  }

  // Opening straight on "show" creates the code right away (once per mount).
  const autoShown = useRef(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: only the first "show" of this mount starts by itself
  useEffect(() => {
    if (step !== "show" || autoShown.current || started || showing) return;
    autoShown.current = true;
    void showCode();
  }, [step]);

  async function requestAccess() {
    setRequesting(true);
    setRequestProblem(null);
    try {
      setStarted(await requestPairingViaTelegram(client));
      setMode("join");
      setStep("pairing");
    } catch (caught) {
      setRequestProblem(pairingProblem(errorCode(caught)));
    } finally {
      setRequesting(false);
    }
  }

  async function afterSignIn() {
    setCheckingVault(true);
    try {
      const next = stepAfterSignIn((await getVault(client)).state);
      if (next === "done") onDone();
      else {
        setStep(next);
        // Stays on "choose" (with the problem) if the request cannot be sent.
        if (next === "choose" && phoneApproval) await requestAccess();
      }
    } catch {
      setStep("choose");
    } finally {
      setCheckingVault(false);
    }
  }

  async function unlock(recoveryCode: string) {
    setUnlocking(true);
    setUnlockError(null);
    try {
      await unlockVault(recoveryCode, client);
      setStep("bootstrap");
    } catch (caught) {
      setUnlockError(t(recoveryErrorKey(errorCode(caught), "join.recovery.failed")));
    } finally {
      setUnlocking(false);
    }
  }

  /**
   * "Entrar con mi teléfono": connect Telegram here, then the other devices approve with a number. With
   * PHONE_MAILBOX_SIGN_IN it asks for the Telegram number instead and reaches them through the relay.
   */
  function approveFromPhone() {
    if (!PHONE_MAILBOX_SIGN_IN) {
      approveAfterTelegram();
      return;
    }
    setPhoneProblem(null);
    leavePairing("phone");
  }

  /** Without the relay mailbox, connect Telegram here and ask the other devices over the Sync channel instead. */
  function approveAfterTelegram() {
    setPhoneApproval(true);
    leavePairing("signin");
  }

  /** The devices of this number get a request; this device then shows the number to tap there. */
  async function signInPhone(phone: string) {
    if (phoneSending) return;
    setPhoneSending(true);
    setPhoneProblem(null);
    try {
      setStarted(await signInWithPhone(phone, client));
      setMode("phone");
      setStep("pairing");
    } catch (caught) {
      const problem = pairingProblem(errorCode(caught));
      // No mailbox to reach (relay down or too old): the Telegram path still ends with the same number.
      if (problem === "relayUnavailable") approveAfterTelegram();
      else setPhoneProblem(problem);
    } finally {
      setPhoneSending(false);
    }
  }

  function openRecovery(from: JoinStep) {
    setRecoveryReturn(from);
    setStep("recovery");
  }

  function cancelOpenPairing() {
    if (pairing && !terminalPairingStates.has(pairing.state))
      void cancelPairing(pairing.id, client).catch(() => undefined);
  }

  function leavePairing(next: JoinStep) {
    showRequest.current += 1;
    setShowing(false);
    setShowProblem(null);
    cancelOpenPairing();
    setStarted(null);
    setMismatch(false);
    setConfirmFailed(false);
    setStep(next);
  }

  /** A new shown code replaces the current one, which is cancelled if still open. */
  function regenerate() {
    cancelOpenPairing();
    void showCode();
  }

  function retry() {
    if (!pairing) return;
    const next = retryStep(pairing.transport, mode);
    leavePairing(next);
    if (next === "show") void showCode();
  }

  /** "Coinciden": only now does this device accept the access granted by the device behind these emojis. */
  async function confirmMatch() {
    if (!pairing || confirming) return;
    setConfirming(true);
    setConfirmFailed(false);
    try {
      session.setPairing(await confirmPairing(pairing.id, client));
    } catch {
      setConfirmFailed(true);
    } finally {
      setConfirming(false);
    }
  }

  /** "No coinciden": stop here. Without a confirmation the API never installs a grant, even if this call fails. */
  function rejectMatch() {
    if (!pairing) return;
    setMismatch(true);
    void cancelPairing(pairing.id, client)
      .then((cancelled) => session.setPairing(cancelled))
      .catch(() => undefined);
  }

  return {
    afterSignIn,
    approveAfterTelegram,
    approveFromPhone,
    checkingVault,
    clearUnlockError: () => setUnlockError(null),
    code,
    confirmFailed,
    confirming,
    confirmMatch,
    join,
    joining,
    joinProblem,
    leavePairing,
    mismatch,
    openRecovery,
    pairing,
    phoneApproval,
    phoneProblem,
    phoneSending,
    recoveryReturn,
    regenerate,
    rejectMatch,
    requestAccess,
    requesting,
    requestProblem,
    retry,
    setCode,
    setStep,
    showCode,
    showing,
    showProblem,
    signInPhone,
    // Right after a regenerate the session still holds the previous pairing for one render.
    shownPairing: pairing && pairing.id === started?.id ? pairing : null,
    step,
    unlock,
    unlocking,
    unlockError,
  };
}

export type JoinFlow = ReturnType<typeof useJoinFlow>;
