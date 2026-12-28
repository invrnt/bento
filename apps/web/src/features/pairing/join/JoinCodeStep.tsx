import { ArrowLeft, MonitorSmartphone, ScanQrCode, Smartphone } from "lucide-react";
import { Button } from "../../../components/Button";
import { Input } from "../../../components/Input";
import { t } from "../../../i18n/dictionary";
import { ChoiceCard, HeroIcon, SetupFrame } from "../../onboarding/SetupFrame";
import { isCompletePairingCode } from "../pairingCode";
import type { PairingProblem } from "../pairingErrors";
import { pairingProblemKeys } from "../pairingErrors";
import { isCodeFieldProblem } from "./joinFlow";
import { ProblemCallout } from "./ProblemCallout";

/** The first step: show a code for the phone to scan, or type the code another device shows. */
export function JoinCodeStep({
  code,
  joining,
  onBack,
  onCodeChange,
  onJoin,
  onNoDevice,
  onPhoneApproval,
  onShowCode,
  problem,
}: {
  code: string;
  joining: boolean;
  onBack?: () => void;
  onCodeChange: (value: string) => void;
  onJoin: () => void;
  onNoDevice: () => void;
  /** "Aprobar desde mi teléfono": connect Telegram here, then type its number on the other device. */
  onPhoneApproval?: () => void;
  onShowCode: () => void;
  problem: PairingProblem | null;
}) {
  const fieldError = isCodeFieldProblem(problem) ? t(pairingProblemKeys[problem]) : undefined;

  return (
    <SetupFrame
      description={t("join.code.body")}
      footer={
        <>
          {onBack ? (
            <Button leadingIcon={<ArrowLeft />} onClick={onBack} variant="ghost">
              {t("setup.back")}
            </Button>
          ) : (
            <span />
          )}
          <Button onClick={onNoDevice} variant="ghost">
            {t("join.code.noDevice")}
          </Button>
        </>
      }
      hero={
        <HeroIcon>
          <MonitorSmartphone />
        </HeroIcon>
      }
      stepKey="code"
      title={t("join.code.title")}
    >
      <div className="grid gap-5">
        <ChoiceCard
          body={t("join.show.choice.body")}
          icon={<ScanQrCode />}
          onClick={onShowCode}
          title={t("join.show.choice.title")}
        />
        {onPhoneApproval ? (
          <ChoiceCard
            body={t("join.phone.choice.body")}
            icon={<Smartphone />}
            onClick={onPhoneApproval}
            title={t("join.phone.choice")}
          />
        ) : null}
        <p
          className="flex items-center gap-3 text-xs font-medium uppercase tracking-wide text-ink-subtle"
          aria-hidden="true"
        >
          <span className="h-px flex-1 bg-line" />
          {t("join.show.or")}
          <span className="h-px flex-1 bg-line" />
        </p>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault();
            onJoin();
          }}
        >
          <Input
            autoCapitalize="characters"
            autoComplete="off"
            autoFocus
            className="h-11 font-mono text-lg tracking-[0.12em]"
            error={fieldError}
            hint={t("join.code.hint")}
            label={t("join.code.label")}
            onChange={(event) => onCodeChange(event.target.value)}
            placeholder={t("join.code.placeholder")}
            spellCheck={false}
            value={code}
            wrapperClassName="max-w-sm"
          />
          <div className="flex flex-wrap items-center gap-3">
            <Button disabled={!isCompletePairingCode(code)} loading={joining} size="lg" type="submit" variant="primary">
              {t("join.code.submit")}
            </Button>
            <p className="text-sm text-ink-muted">{t("join.code.scanHint")}</p>
          </div>
          {problem && !fieldError ? (
            <ProblemCallout
              action={
                problem === "relayUnavailable" ? (
                  <Button onClick={onNoDevice} size="sm">
                    {t("join.code.useTelegram")}
                  </Button>
                ) : undefined
              }
              problem={problem}
            />
          ) : null}
        </form>
      </div>
    </SetupFrame>
  );
}
