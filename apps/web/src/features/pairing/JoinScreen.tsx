import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import { BootstrapStep } from "./join/BootstrapStep";
import { JoinCodeStep } from "./join/JoinCodeStep";
import {
  AlreadyMemberStep,
  ChooseStep,
  NoVaultStep,
  RecoveryStep,
  RemovedStep,
  SignInStep,
} from "./join/JoinInfoSteps";
import type { JoinStep } from "./join/joinFlow";
import { PairingStep } from "./join/PairingStep";
import { PhoneStep } from "./join/PhoneStep";
import { ShowCodeStep } from "./join/ShowCodeStep";
import { useJoinFlow } from "./join/useJoinFlow";

export type { JoinStep } from "./join/joinFlow";

export type JoinScreenProps = {
  /** This device is already part of a vault (e.g. a join link opened on a set-up device). */
  alreadyMember?: boolean;
  client?: ApiClient;
  initialCode?: string;
  /** `removed`: another device removed this one; explain it calmly before joining again. */
  /** `show` (desktop default): show a code for the phone to scan; a prefilled `initialCode` opens `code` instead. */
  initialStep?: Extract<JoinStep, "show" | "code" | "choose" | "removed">;
  loginPollIntervalMs?: number;
  onBack?: () => void;
  onCreateVault?: () => void;
  onDone: () => void;
  onLocalOnly?: () => void;
  pollIntervalMs?: number;
  qrRefreshMs?: number;
};

/** New device: join with a code or link, or sign in and use the recovery kit / ask other devices. */
export function JoinScreen({
  alreadyMember = false,
  client = apiClient,
  initialCode = "",
  initialStep = "code",
  loginPollIntervalMs,
  onBack,
  onCreateVault,
  onDone,
  onLocalOnly,
  pollIntervalMs = 1000,
  qrRefreshMs,
}: JoinScreenProps) {
  const flow = useJoinFlow({ alreadyMember, client, initialCode, initialStep, onDone, pollIntervalMs });
  const { pairing, setStep, step } = flow;

  switch (step) {
    case "already":
      return <AlreadyMemberStep onDone={onDone} />;
    case "signin":
      return (
        <SignInStep
          checkingVault={flow.checkingVault}
          client={client}
          loginPollIntervalMs={loginPollIntervalMs}
          onAuthorized={() => void flow.afterSignIn()}
          onBack={() => setStep("code")}
          phoneApproval={flow.phoneApproval}
          qrRefreshMs={qrRefreshMs}
        />
      );
    case "choose":
      return (
        <ChooseStep
          onHaveCode={() => setStep("code")}
          onLocalOnly={onLocalOnly}
          onRecovery={() => flow.openRecovery("choose")}
          onRequest={() => void flow.requestAccess()}
          requestProblem={flow.requestProblem}
          requesting={flow.requesting}
        />
      );
    case "recovery":
      return (
        <RecoveryStep
          busy={flow.unlocking}
          error={flow.unlockError}
          onBack={() => setStep(flow.recoveryReturn)}
          onChange={flow.clearUnlockError}
          onSubmit={(value) => void flow.unlock(value)}
        />
      );
    case "removed":
      return (
        <RemovedStep
          onLocalOnly={onLocalOnly}
          onRecovery={() => flow.openRecovery("removed")}
          onRejoin={() => setStep("code")}
        />
      );
    case "phone":
      return (
        <PhoneStep
          onBack={() => setStep("code")}
          onSubmit={(phone) => void flow.signInPhone(phone)}
          onUseTelegram={flow.approveAfterTelegram}
          problem={flow.phoneProblem}
          submitting={flow.phoneSending}
        />
      );
    case "no-vault":
      return <NoVaultStep onBack={() => setStep("code")} onCreateVault={onCreateVault} />;
    case "bootstrap":
      return <BootstrapStep client={client} onDone={onDone} pollIntervalMs={pollIntervalMs} />;
    case "show":
      return (
        <ShowCodeStep
          onCancel={() => flow.leavePairing("code")}
          onNoDevice={() => flow.leavePairing("signin")}
          onPhoneApproval={flow.approveFromPhone}
          onRegenerate={flow.regenerate}
          onUseTelegram={() => flow.leavePairing("signin")}
          pairing={flow.shownPairing}
          problem={flow.showProblem}
          starting={flow.showing}
        />
      );
  }

  if (step === "pairing" && pairing) {
    return (
      <PairingStep
        confirmFailed={flow.confirmFailed}
        confirming={flow.confirming}
        mismatch={flow.mismatch}
        onCancel={() => flow.leavePairing("code")}
        onMatch={() => void flow.confirmMatch()}
        onNoDevice={() => flow.leavePairing("signin")}
        onNoMatch={flow.rejectMatch}
        onRetry={flow.retry}
        pairing={pairing}
      />
    );
  }

  return (
    <JoinCodeStep
      code={flow.code}
      joining={flow.joining}
      // Arriving from the "removed" explanation, going back returns there.
      onBack={initialStep === "removed" ? () => setStep("removed") : onBack}
      onCodeChange={flow.setCode}
      onJoin={() => void flow.join()}
      onNoDevice={() => setStep("signin")}
      onPhoneApproval={flow.approveFromPhone}
      onShowCode={() => void flow.showCode()}
      problem={flow.joinProblem}
    />
  );
}
