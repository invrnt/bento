import { CircleCheck, MonitorSmartphone, ShieldAlert, TriangleAlert } from "lucide-react";
import { useState } from "react";
import type { ApiClient } from "../../api/client";
import type { PairingRequest } from "../../api/pairing";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Spinner } from "../../components/Spinner";
import { LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { deviceDisplayName } from "../devices/deviceLabels";
import { tf } from "../onboarding/format";
import { NumberEntry } from "./PairingNumber";
import { SasEmojis, SasHint } from "./SasEmojis";
import { reviewProblemKey, reviewStatus, usePairingRequestReview } from "./usePairingRequests";

/**
 * A join request. A new device that shows a number: "¿Eres tú…?" and the number from its screen, typed (a wrong one
 * refuses the request). Older devices: the emojis to compare, then approve or reject.
 */
export function PairingRequestReviewDialog({
  client,
  onClose,
  pollIntervalMs,
  request,
}: {
  client: ApiClient;
  onClose: (handled: boolean) => void;
  pollIntervalMs: number;
  request: PairingRequest;
}) {
  const review = usePairingRequestReview(client, request, pollIntervalMs, () => onClose(true));
  const { acting, decide, failure, loading, pairing } = review;
  const name = deviceDisplayName(request.device_name, request.platform);
  const state = pairing?.state;
  const { done, ended, working } = reviewStatus(state);
  const [typed, setTyped] = useState("");
  const asking = !loading && !done && !ended && pairing?.sas;

  if (pairing?.number_entry && asking) {
    const busy = acting !== null || working;
    const approve = () => void decide(true, Number(typed));
    return (
      <Dialog
        actions={
          <>
            <Button disabled={busy} loading={acting === "reject"} onClick={() => void decide(false)}>
              {t("hostPair.number.notMe")}
            </Button>
            <Button
              disabled={busy || typed.length !== 2}
              loading={acting === "approve" || working}
              onClick={approve}
              variant="primary"
            >
              {t("hostPair.number.approve")}
            </Button>
          </>
        }
        icon={<MonitorSmartphone />}
        onOpenChange={(open) => !open && onClose(false)}
        open
        size="md"
        title={tf("hostPair.number.title", { name })}
      >
        <div aria-live="polite" className="grid gap-5">
          <p className="text-center text-base text-ink-muted">{t("hostPair.number.body")}</p>
          <NumberEntry disabled={busy} onChange={setTyped} onSubmit={approve} value={typed} />
          {working ? (
            <p className="flex items-center justify-center gap-2.5 text-sm text-ink-muted" role="status">
              <Spinner className="size-3.5 text-accent-ink" />
              {tf("hostPair.approving", { name })}
            </p>
          ) : null}
          <Callout icon={<ShieldAlert />} tone="warning">
            {t("hostPair.number.warning")}
          </Callout>
          {failure ? (
            <Callout role="alert" tone="danger">
              {t(failure)}
            </Callout>
          ) : null}
        </div>
      </Dialog>
    );
  }

  return (
    <Dialog
      actions={
        done ? (
          <Button data-autofocus onClick={() => onClose(true)} variant="primary">
            {t("hostPair.done")}
          </Button>
        ) : ended ? (
          <Button data-autofocus onClick={() => onClose(true)} variant="primary">
            {t("common.close")}
          </Button>
        ) : (
          <>
            <Button
              disabled={acting !== null || loading || working}
              loading={acting === "reject"}
              onClick={() => void decide(false)}
            >
              {t("hostPair.approve.reject")}
            </Button>
            <Button
              data-autofocus
              disabled={acting !== null || loading || working || !pairing?.sas}
              loading={acting === "approve" || working}
              onClick={() => void decide(true)}
              variant="primary"
            >
              {t("hostPair.approve.accept")}
            </Button>
          </>
        )
      }
      icon={<MonitorSmartphone />}
      onOpenChange={(open) => !open && onClose(done)}
      open
      size="md"
      title={tf("hostPair.approve.title", { name })}
    >
      <div aria-live="polite" className="grid gap-4">
        {loading ? <LoadingState label={t("pairReq.loading")} /> : null}
        {!loading && pairing?.sas && !done && !ended ? (
          <>
            <p className="text-center text-base text-ink-muted">{t("hostPair.approve.body")}</p>
            <SasEmojis emojis={pairing.sas} />
            <SasHint />
          </>
        ) : null}
        {done ? (
          <Callout icon={<CircleCheck />} role="status" title={t("hostPair.completed.title")} tone="success">
            {tf("hostPair.completed.body", { name })}
          </Callout>
        ) : null}
        {pairing && ended && state !== "rejected" ? (
          // Includes `pairing_request_taken`: someone answered first, maybe not one of this person's devices.
          <Callout icon={<TriangleAlert />} role="alert" title={t("hostPair.failed.title")} tone="danger">
            {t(state === "expired" ? "pairReq.expired" : reviewProblemKey(pairing.error?.code))}
          </Callout>
        ) : null}
        {failure ? (
          <Callout role="alert" tone="danger">
            {t(failure)}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
