import { ArrowLeft, CircleCheck, LifeBuoy, ShieldCheck, TriangleAlert, Unplug, Users } from "lucide-react";
import type { ApiClient } from "../../../api/client";
import { Button } from "../../../components/Button";
import { Spinner } from "../../../components/Spinner";
import { t } from "../../../i18n/dictionary";
import { TelegramSignIn } from "../../account/TelegramSignIn";
import { ChoiceCard, HeroIcon, SetupFrame } from "../../onboarding/SetupFrame";
import { RecoveryCodeForm } from "../../recovery/RecoveryCodeForm";
import type { PairingProblem } from "../pairingErrors";
import { ProblemCallout } from "./ProblemCallout";

/** A join link opened on a device that already belongs to a vault. */
export function AlreadyMemberStep({ onDone }: { onDone: () => void }) {
  return (
    <SetupFrame
      description={t("join.already.body")}
      footer={
        <Button className="ml-auto" onClick={onDone} variant="primary">
          {t("join.already.back")}
        </Button>
      }
      hero={
        <HeroIcon tone="success">
          <CircleCheck />
        </HeroIcon>
      }
      stepKey="already"
      title={t("join.already.title")}
      width="md"
    />
  );
}

/** No other device at hand: sign in to Telegram first, then the vault state decides the next step. */
export function SignInStep({
  checkingVault,
  client,
  loginPollIntervalMs,
  onAuthorized,
  onBack,
  phoneApproval = false,
  qrRefreshMs,
}: {
  checkingVault: boolean;
  client: ApiClient;
  loginPollIntervalMs?: number;
  onAuthorized: () => void;
  onBack: () => void;
  /** Signing in to approve from the phone: say what comes next. */
  phoneApproval?: boolean;
  qrRefreshMs?: number;
}) {
  return (
    <SetupFrame
      description={t(phoneApproval ? "join.signin.phoneBody" : "join.signin.body")}
      footer={
        <Button leadingIcon={<ArrowLeft />} onClick={onBack} variant="ghost">
          {t("setup.back")}
        </Button>
      }
      stepKey="signin"
      title={t("join.signin.title")}
    >
      {checkingVault ? (
        <p className="flex items-center gap-2.5 text-base text-ink" role="status">
          <Spinner className="text-accent-ink" />
          {t("join.signin.checking")}
        </p>
      ) : (
        <TelegramSignIn
          client={client}
          onAuthorized={onAuthorized}
          pollIntervalMs={loginPollIntervalMs}
          qrRefreshMs={qrRefreshMs}
        />
      )}
    </SetupFrame>
  );
}

/** Signed in to a vault this device cannot open yet: ask the other devices, or use the recovery kit. */
export function ChooseStep({
  onHaveCode,
  onLocalOnly,
  onRecovery,
  onRequest,
  requestProblem,
  requesting,
}: {
  onHaveCode: () => void;
  onLocalOnly?: () => void;
  onRecovery: () => void;
  onRequest: () => void;
  requestProblem: PairingProblem | null;
  requesting: boolean;
}) {
  return (
    <SetupFrame
      description={t("join.choose.body")}
      footer={
        <>
          <Button onClick={onHaveCode} variant="ghost">
            {t("join.choose.haveCode")}
          </Button>
          {onLocalOnly ? (
            <Button onClick={onLocalOnly} variant="ghost">
              {t("firstRun.welcome.localOnly")}
            </Button>
          ) : null}
        </>
      }
      hero={
        <HeroIcon>
          <ShieldCheck />
        </HeroIcon>
      }
      stepKey="choose"
      title={t("join.choose.title")}
    >
      <div className="grid gap-3">
        <ChoiceCard
          body={t("join.choose.request.body")}
          icon={<Users />}
          loading={requesting}
          onClick={onRequest}
          title={t("join.choose.request.title")}
        />
        <ChoiceCard
          body={t("join.choose.recovery.body")}
          icon={<LifeBuoy />}
          onClick={onRecovery}
          title={t("join.choose.recovery.title")}
        />
        {requestProblem ? <ProblemCallout problem={requestProblem} /> : null}
      </div>
    </SetupFrame>
  );
}

export function RecoveryStep({
  busy,
  error,
  onBack,
  onChange,
  onSubmit,
}: {
  busy: boolean;
  error: string | null;
  onBack: () => void;
  onChange: () => void;
  onSubmit: (code: string) => void;
}) {
  return (
    <SetupFrame
      description={t("join.recovery.body")}
      footer={
        <Button leadingIcon={<ArrowLeft />} onClick={onBack} variant="ghost">
          {t("setup.back")}
        </Button>
      }
      hero={
        <HeroIcon>
          <LifeBuoy />
        </HeroIcon>
      }
      stepKey="recovery"
      title={t("join.recovery.title")}
    >
      <RecoveryCodeForm
        busy={busy}
        error={error}
        onChange={onChange}
        onSubmit={onSubmit}
        submitLabel={t("join.recovery.submit")}
      />
    </SetupFrame>
  );
}

/** Another device removed this one: explain it calmly before joining again. */
export function RemovedStep({
  onLocalOnly,
  onRecovery,
  onRejoin,
}: {
  onLocalOnly?: () => void;
  onRecovery: () => void;
  onRejoin: () => void;
}) {
  return (
    <SetupFrame
      description={
        <>
          <p>{t("join.removed.body")}</p>
          <p className="mt-2">{t("join.removed.next")}</p>
        </>
      }
      footer={
        <>
          {onLocalOnly ? (
            <Button onClick={onLocalOnly} variant="ghost">
              {t("firstRun.welcome.localOnly")}
            </Button>
          ) : (
            <span />
          )}
          <div className="flex flex-wrap items-center gap-2">
            <Button leadingIcon={<LifeBuoy />} onClick={onRecovery} variant="secondary">
              {t("join.choose.recovery.title")}
            </Button>
            <Button onClick={onRejoin} variant="primary">
              {t("join.removed.rejoin")}
            </Button>
          </div>
        </>
      }
      hero={
        <HeroIcon>
          <Unplug />
        </HeroIcon>
      }
      stepKey="removed"
      title={t("join.removed.title")}
    />
  );
}

/** Signed in to an account without a vault yet. */
export function NoVaultStep({ onBack, onCreateVault }: { onBack: () => void; onCreateVault?: () => void }) {
  return (
    <SetupFrame
      description={t("join.noVault.body")}
      footer={
        <>
          <Button leadingIcon={<ArrowLeft />} onClick={onBack} variant="ghost">
            {t("setup.back")}
          </Button>
          {onCreateVault ? (
            <Button onClick={onCreateVault} variant="primary">
              {t("join.noVault.create")}
            </Button>
          ) : null}
        </>
      }
      hero={
        <HeroIcon tone="warning">
          <TriangleAlert />
        </HeroIcon>
      }
      stepKey="no-vault"
      title={t("join.noVault.title")}
      width="md"
    />
  );
}
