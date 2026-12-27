import { ArrowLeft, Check, Copy, RotateCw, Timer } from "lucide-react";
import { useEffect, useState } from "react";
import type { Pairing } from "../../../api/pairing";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { IconButton } from "../../../components/IconButton";
import { QrCode } from "../../../components/QrCode";
import { Spinner } from "../../../components/Spinner";
import { t } from "../../../i18n/dictionary";
import { copyText } from "../../../lib/clipboard";
import { formatClock, tf } from "../../onboarding/format";
import { SetupFrame } from "../../onboarding/SetupFrame";
import { useSecondsLeft } from "../../onboarding/useNow";
import type { PairingProblem } from "../pairingErrors";
import { ProblemCallout } from "./ProblemCallout";
import { StepList } from "./StepList";

/** "Escanear desde mi móvil": a big QR plus the code, until the phone's in-app scanner joins the room. */
export function ShowCodeStep({
  onCancel,
  onNoDevice,
  onPhoneApproval,
  onRegenerate,
  onUseTelegram,
  pairing,
  problem,
  starting,
}: {
  onCancel: () => void;
  onNoDevice: () => void;
  onPhoneApproval?: () => void;
  onRegenerate: () => void;
  onUseTelegram: () => void;
  pairing: Pairing | null;
  problem: PairingProblem | null;
  starting: boolean;
}) {
  const [copied, setCopied] = useState(false);
  const live = pairing?.state === "waiting" ? pairing : null;
  const deadline = live?.expires_at ? new Date(live.expires_at).getTime() : null;
  const secondsLeft = useSecondsLeft(deadline);
  const expired = live !== null && deadline !== null && secondsLeft <= 0;

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new code resets the "copied" hint
  useEffect(() => setCopied(false), [live?.code]);

  async function copy(value: string) {
    if (await copyText(value)) setCopied(true);
  }

  return (
    <SetupFrame
      description={t("join.show.body")}
      footer={
        <>
          <Button leadingIcon={<ArrowLeft />} onClick={onCancel} variant="ghost">
            {t("join.show.typeInstead")}
          </Button>
          {onPhoneApproval ? (
            <Button onClick={onPhoneApproval} variant="ghost">
              {t("join.phone.choice")}
            </Button>
          ) : null}
          <Button onClick={onNoDevice} variant="ghost">
            {t("join.code.noDevice")}
          </Button>
        </>
      }
      stepKey="show"
      title={t("join.show.title")}
    >
      {problem ? (
        <ProblemCallout
          action={
            problem === "relayUnavailable" ? (
              <Button onClick={onUseTelegram} size="sm">
                {t("join.code.useTelegram")}
              </Button>
            ) : (
              <Button leadingIcon={<RotateCw />} onClick={onRegenerate} size="sm">
                {t("common.retry")}
              </Button>
            )
          }
          problem={problem}
        />
      ) : (
        <div aria-live="polite" className="grid gap-6 sm:grid-cols-[16rem_minmax(0,1fr)] sm:items-center">
          <div className="grid justify-items-center gap-3">
            <div className="mx-auto w-full max-w-[16rem] rounded-xl border border-line bg-white p-2 shadow-xs">
              {live?.qr && !expired ? (
                <QrCode label={t("join.show.qr.label")} matrix={live.qr} />
              ) : (
                <div
                  className="grid aspect-square place-items-center rounded-lg bg-sunken text-ink-subtle"
                  role="status"
                >
                  {expired ? <Timer aria-hidden="true" className="size-8" /> : <Spinner />}
                  {starting ? <span className="sr-only">{t("join.show.loading")}</span> : null}
                </div>
              )}
            </div>
            {live?.code && !expired ? (
              <div className="flex items-center gap-1.5">
                <span className="font-mono text-xl font-semibold tracking-[0.1em] text-ink" data-testid="show-code">
                  {live.code}
                </span>
                <IconButton
                  icon={copied ? <Check /> : <Copy />}
                  label={copied ? t("hostPair.copied") : t("hostPair.code.copy")}
                  onClick={() => void copy(live.code!)}
                />
              </div>
            ) : null}
          </div>
          <div className="grid min-w-0 gap-4">
            <StepList steps={[t("join.show.step1"), t("join.show.step2"), t("join.show.step3")]} />
            {expired ? (
              <Callout
                action={
                  <Button leadingIcon={<RotateCw />} onClick={onRegenerate} size="sm" variant="primary">
                    {t("hostPair.newCode")}
                  </Button>
                }
                icon={<Timer />}
                role="status"
                title={t("hostPair.expired.title")}
                tone="warning"
              >
                {t("join.show.expiredBody")}
              </Callout>
            ) : live ? (
              <>
                <p className="flex items-center gap-2 text-sm tabular-nums text-ink-muted">
                  <Timer aria-hidden="true" className="size-4 shrink-0" />
                  {tf("hostPair.expiresIn", { time: formatClock(secondsLeft) })}
                </p>
                <p className="flex items-center gap-2.5 text-sm text-ink-muted" role="status">
                  <Spinner className="size-3.5 text-accent-ink" />
                  {t("join.show.waiting")}
                </p>
              </>
            ) : null}
          </div>
        </div>
      )}
    </SetupFrame>
  );
}
