import { ShieldAlert, Timer, TriangleAlert } from "lucide-react";
import type { Pairing } from "../../../api/pairing";
import { needsGuestConfirmation, showsGuestNumber } from "../../../api/pairing";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { QrCode } from "../../../components/QrCode";
import { Spinner } from "../../../components/Spinner";
import { t } from "../../../i18n/dictionary";
import { tf } from "../../onboarding/format";
import { HeroIcon, SetupFrame } from "../../onboarding/SetupFrame";
import { PairingNumber } from "../PairingNumber";
import { PairingVaultSummary } from "../PairingVaultSummary";
import { pairingProblem, pairingProblemKeys } from "../pairingErrors";
import { SasEmojis } from "../SasEmojis";
import { StepList } from "./StepList";

/** A pairing in progress: the emoji check, waiting for the other device, the Telegram login, or how it ended. */
export function PairingStep({
  confirmFailed,
  confirming,
  mismatch,
  onCancel,
  onMatch,
  onNoDevice,
  onNoMatch,
  onRetry,
  pairing,
}: {
  confirmFailed: boolean;
  confirming: boolean;
  mismatch: boolean;
  onCancel: () => void;
  onMatch: () => void;
  onNoDevice: () => void;
  onNoMatch: () => void;
  onRetry: () => void;
  pairing: Pairing;
}) {
  const failureFooter = (
    <>
      <Button onClick={onNoDevice} variant="ghost">
        {t("join.code.noDevice")}
      </Button>
      <Button onClick={onRetry} variant="primary">
        {t("join.pairing.retry")}
      </Button>
    </>
  );

  if (mismatch) {
    return (
      <SetupFrame
        description={t("join.pairing.mismatchBody")}
        footer={failureFooter}
        hero={
          <HeroIcon tone="warning">
            <ShieldAlert />
          </HeroIcon>
        }
        stepKey="pairing-mismatch"
        title={t("join.pairing.mismatchTitle")}
        width="md"
      />
    );
  }

  if (showsGuestNumber(pairing) && pairing.host_approved) {
    // The device behind this number approved: accept only if the person tapped it there themselves.
    return (
      <SetupFrame
        description={tf("join.number.approvedBody", { number: String(pairing.number) })}
        footer={
          <>
            <Button disabled={confirming} onClick={onNoMatch}>
              {t("join.number.no")}
            </Button>
            <Button loading={confirming} onClick={onMatch} variant="primary">
              {t("join.number.yes")}
            </Button>
          </>
        }
        stepKey="pairing-number-approved"
        title={t("join.number.approvedTitle")}
      >
        <div className="grid gap-5 py-2">
          <PairingNumber number={pairing.number} />
          <PairingVaultSummary vault={pairing.vault} />
          {confirmFailed ? (
            <Callout role="alert" tone="danger">
              {t("join.pairing.confirmFailed")}
            </Callout>
          ) : null}
        </div>
      </SetupFrame>
    );
  }

  if (showsGuestNumber(pairing)) {
    return (
      <SetupFrame
        description={t("join.number.body")}
        footer={
          <Button onClick={onCancel} variant="ghost">
            {t("hostPair.cancel")}
          </Button>
        }
        stepKey="pairing-number"
        title={t("join.number.title")}
      >
        <div aria-live="polite" className="grid gap-5 py-2">
          <PairingNumber number={pairing.number} />
          <p className="flex items-center justify-center gap-2.5 text-sm text-ink-muted" role="status">
            <Spinner className="size-3.5 text-accent-ink" />
            {t("join.number.waiting")}
          </p>
          {pairing.sas ? (
            // Devices with an older Bento still review with emojis: compare them and confirm here instead.
            <details className="rounded-lg border border-line px-4 py-3 text-sm text-ink-muted">
              <summary className="cursor-pointer font-medium text-ink">{t("join.number.emojis")}</summary>
              <div className="mt-4 grid gap-4">
                <p>{t("join.pairing.matchBody")}</p>
                <SasEmojis emojis={pairing.sas} />
                <div className="flex flex-wrap justify-end gap-2">
                  <Button disabled={confirming} onClick={onNoMatch} size="sm">
                    {t("join.pairing.noMatch")}
                  </Button>
                  <Button loading={confirming} onClick={onMatch} size="sm" variant="primary">
                    {t("join.pairing.match")}
                  </Button>
                </div>
              </div>
            </details>
          ) : null}
          {confirmFailed ? (
            <Callout role="alert" tone="danger">
              {t("join.pairing.confirmFailed")}
            </Callout>
          ) : null}
        </div>
      </SetupFrame>
    );
  }

  if (needsGuestConfirmation(pairing) && pairing.sas) {
    return (
      <SetupFrame
        description={t("join.pairing.matchBody")}
        footer={
          <>
            <Button disabled={confirming} onClick={onNoMatch}>
              {t("join.pairing.noMatch")}
            </Button>
            <Button loading={confirming} onClick={onMatch} variant="primary">
              {t("join.pairing.match")}
            </Button>
          </>
        }
        stepKey="pairing-match"
        title={t("join.pairing.matchTitle")}
      >
        <div className="grid gap-5 py-2">
          <SasEmojis emojis={pairing.sas} />
          <PairingVaultSummary vault={pairing.vault} />
          {confirmFailed ? (
            <Callout role="alert" tone="danger">
              {t("join.pairing.confirmFailed")}
            </Callout>
          ) : null}
        </div>
      </SetupFrame>
    );
  }

  const confirmedFallback = pairing.transport === "telegram" && pairing.state === "approving";

  if (pairing.via_phone && (pairing.state === "waiting" || pairing.state === "connected")) {
    // The request sits in the account's mailbox until one of its devices opens it.
    return (
      <SetupFrame
        description={t("join.phone.waitingBody")}
        footer={
          <Button onClick={onCancel} variant="ghost">
            {t("hostPair.cancel")}
          </Button>
        }
        stepKey="pairing-phone"
        title={t("join.phone.waitingTitle")}
        width="md"
      >
        <div aria-live="polite" className="grid gap-5 py-2">
          <p className="flex items-center justify-center gap-2.5 text-sm text-ink-muted" role="status">
            <Spinner className="size-3.5 text-accent-ink" />
            {pairing.state === "connected" ? t("join.pairing.connectingTitle") : t("join.phone.waiting")}
          </p>
          {pairing.qr && pairing.state === "waiting" ? (
            // No notification? The same room also takes the phone's in-app scanner.
            <details className="rounded-lg border border-line px-4 py-3 text-sm text-ink-muted">
              <summary className="cursor-pointer font-medium text-ink">{t("join.phone.showCode")}</summary>
              <div className="mt-4 grid justify-items-center gap-3">
                <div className="w-full max-w-[14rem] rounded-xl border border-line bg-white p-2 shadow-xs">
                  <QrCode label={t("join.show.qr.label")} matrix={pairing.qr} />
                </div>
                <p className="font-mono text-base tracking-[0.12em] text-ink">{pairing.code}</p>
              </div>
            </details>
          ) : null}
        </div>
      </SetupFrame>
    );
  }

  switch (pairing.state) {
    case "awaiting_approval":
    case "approving":
      return (
        <SetupFrame
          description={confirmedFallback ? t("join.pairing.confirmedBody") : t("join.pairing.confirmBody")}
          footer={
            <Button onClick={onCancel} variant="ghost">
              {t("hostPair.cancel")}
            </Button>
          }
          stepKey="pairing-confirm"
          title={t("join.pairing.confirmTitle")}
        >
          <div aria-live="polite" className="grid gap-5 py-2">
            {typeof pairing.number === "number" ? (
              <PairingNumber number={pairing.number} />
            ) : pairing.sas ? (
              <SasEmojis emojis={pairing.sas} />
            ) : null}
            {confirmedFallback ? <PairingVaultSummary vault={pairing.vault} /> : null}
            <p className="flex items-center justify-center gap-2.5 text-sm text-ink-muted" role="status">
              <Spinner className="size-3.5 text-accent-ink" />
              {confirmedFallback
                ? t("join.pairing.waitingAccess")
                : pairing.state === "approving"
                  ? t("join.pairing.receiving")
                  : t("join.pairing.waitingApproval")}
            </p>
          </div>
        </SetupFrame>
      );
    case "needs_telegram_login":
      return (
        <SetupFrame
          description={t("join.pairing.telegramBody")}
          footer={
            <Button onClick={onCancel} variant="ghost">
              {t("hostPair.cancel")}
            </Button>
          }
          stepKey="pairing-telegram"
          title={t("join.pairing.telegramTitle")}
        >
          <div className="grid gap-6 sm:grid-cols-[16rem_minmax(0,1fr)] sm:items-center">
            <div className="mx-auto w-full max-w-[16rem] rounded-xl border border-line bg-white p-2 shadow-xs">
              {pairing.telegram_qr ? (
                <QrCode label={t("signIn.qr.label")} matrix={pairing.telegram_qr} />
              ) : (
                <div
                  className="grid aspect-square place-items-center rounded-lg bg-sunken text-ink-subtle"
                  role="status"
                >
                  <Spinner />
                </div>
              )}
            </div>
            <StepList steps={[t("signIn.qr.step1"), t("signIn.qr.step2"), t("signIn.qr.step3")]} />
          </div>
        </SetupFrame>
      );
    case "rejected":
      return (
        <SetupFrame
          description={t("join.pairing.rejectedBody")}
          footer={failureFooter}
          hero={
            <HeroIcon tone="warning">
              <TriangleAlert />
            </HeroIcon>
          }
          stepKey="pairing-rejected"
          title={t("join.pairing.rejectedTitle")}
          width="md"
        />
      );
    case "expired":
      return (
        <SetupFrame
          description={t("join.pairing.expiredBody")}
          footer={failureFooter}
          hero={
            <HeroIcon tone="warning">
              <Timer />
            </HeroIcon>
          }
          stepKey="pairing-expired"
          title={t("join.pairing.expiredTitle")}
          width="md"
        />
      );
    case "cancelled":
      return (
        <SetupFrame
          description={t("join.pairing.cancelledBody")}
          footer={failureFooter}
          hero={
            <HeroIcon tone="warning">
              <TriangleAlert />
            </HeroIcon>
          }
          stepKey="pairing-cancelled"
          title={t("join.pairing.cancelledTitle")}
          width="md"
        />
      );
    case "failed":
      return (
        <SetupFrame
          description={t(pairingProblemKeys[pairingProblem(pairing.error?.code)])}
          footer={failureFooter}
          hero={
            <HeroIcon tone="danger">
              <TriangleAlert />
            </HeroIcon>
          }
          stepKey="pairing-failed"
          title={t("join.pairing.failedTitle")}
          width="md"
        />
      );
    default:
      return (
        <SetupFrame
          description={
            pairing.transport === "telegram" ? t("join.pairing.requestBody") : t("join.pairing.connectingBody")
          }
          footer={
            <Button onClick={onCancel} variant="ghost">
              {t("hostPair.cancel")}
            </Button>
          }
          hero={
            <HeroIcon>
              <Spinner className="size-5" />
            </HeroIcon>
          }
          stepKey="pairing-waiting"
          title={pairing.transport === "telegram" ? t("join.pairing.requestTitle") : t("join.pairing.connectingTitle")}
          width="md"
        />
      );
  }
}
