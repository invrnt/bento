import { CircleCheck, MonitorSmartphone, Timer, TriangleAlert, Unplug } from "lucide-react";
import type { ApiClient } from "../../api/client";
import { apiClient } from "../../api/client";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { Spinner } from "../../components/Spinner";
import { LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { deviceDisplayName } from "../devices/deviceLabels";
import { tf } from "../onboarding/format";
import { AddDeviceActions } from "./add-device/AddDeviceActions";
import { EnterCodeForm } from "./add-device/EnterCodeForm";
import { HostCodePanel } from "./add-device/HostCodePanel";
import { useAddDevice } from "./add-device/useAddDevice";
import { pairingProblem, pairingProblemKeys } from "./pairingErrors";
import { SasEmojis, SasHint } from "./SasEmojis";

export type AddDeviceDialogProps = {
  client?: ApiClient;
  onAdded?: () => void;
  onOpenChange: (open: boolean) => void;
  open: boolean;
  pollIntervalMs?: number;
};

/**
 * Ajustes › Dispositivos › Añadir dispositivo: big QR + code, then "¿Añadir «…»?" with the emojis.
 * "¿El otro equipo muestra un código?" switches to typing the code a new device shows (`/pairing/add-device`).
 */
export function AddDeviceDialog({
  client = apiClient,
  onAdded,
  onOpenChange,
  open,
  pollIntervalMs = 1000,
}: AddDeviceDialogProps) {
  const flow = useAddDevice({ client, onAdded, onOpenChange, open, pollIntervalMs });
  const { mode, pairing, phase } = flow;
  const peerName = pairing?.peer ? deviceDisplayName(pairing.peer.device_name, pairing.peer.platform) : "";
  const problem = pairingProblem(pairing?.error?.code);

  return (
    <Dialog
      actions={
        <AddDeviceActions
          acting={flow.acting}
          onApprove={() => void flow.decide(true)}
          onClose={flow.close}
          onReject={() => void flow.decide(false)}
          onRetry={flow.retry}
          onShowOwnCode={() => void flow.start()}
          phase={phase}
          typed={mode === "enter"}
        />
      }
      icon={<MonitorSmartphone />}
      onOpenChange={(next) => (next ? onOpenChange(true) : flow.close())}
      open={open}
      size="lg"
      title={phase === "approve" ? tf("hostPair.approve.title", { name: peerName }) : t("hostPair.title")}
    >
      <div aria-live="polite" className="grid gap-5">
        {phase === "loading" ? <LoadingState label={t("hostPair.loading")} /> : null}

        {phase === "relay-unavailable" ? (
          <Callout icon={<Unplug />} role="alert" title={t("hostPair.relay.title")} tone="warning">
            <p>{t("hostPair.relay.body")}</p>
            <p className="mt-2">{t("hostPair.relay.fallback")}</p>
          </Callout>
        ) : null}

        {phase === "start-failed" ? (
          <Callout role="alert" tone="danger">
            {t("hostPair.startFailed")}
          </Callout>
        ) : null}

        {phase === "code" && pairing ? (
          <HostCodePanel onEnterOtherCode={flow.enterOtherCode} pairing={pairing} secondsLeft={flow.secondsLeft} />
        ) : null}

        {phase === "enter-code" ? (
          <EnterCodeForm
            adding={flow.adding}
            code={flow.enteredCode}
            onCodeChange={flow.setEnteredCode}
            onSubmit={() => void flow.addByCode()}
            problem={flow.addProblem}
          />
        ) : null}

        {phase === "connecting" ? (
          <p className="flex items-center justify-center gap-2.5 py-8 text-base text-ink" role="status">
            <Spinner className="text-accent-ink" />
            {t("hostPair.enter.connecting")}
          </p>
        ) : null}

        {phase === "approve" && pairing?.sas ? (
          <div className="grid gap-4 py-2">
            <p className="text-center text-base text-ink-muted">{t("hostPair.approve.body")}</p>
            <SasEmojis emojis={pairing.sas} />
            <SasHint />
          </div>
        ) : null}

        {phase === "approving" ? (
          <p className="flex items-center justify-center gap-2.5 py-8 text-base text-ink" role="status">
            <Spinner className="text-accent-ink" />
            {tf("hostPair.approving", { name: peerName })}
          </p>
        ) : null}

        {phase === "guest-login" ? (
          <p className="flex items-center justify-center gap-2.5 py-8 text-center text-base text-ink" role="status">
            <Spinner className="text-accent-ink" />
            {tf("hostPair.guestLogin", { name: peerName })}
          </p>
        ) : null}

        {phase === "completed" ? (
          <Callout icon={<CircleCheck />} role="status" title={t("hostPair.completed.title")} tone="success">
            {tf("hostPair.completed.body", { name: peerName })}
          </Callout>
        ) : null}

        {phase === "rejected" ? (
          <Callout role="status" title={t("hostPair.rejected.title")} tone="neutral">
            {t("hostPair.rejected.body")}
          </Callout>
        ) : null}

        {phase === "expired" ? (
          <Callout icon={<Timer />} role="status" title={t("hostPair.expired.title")} tone="warning">
            {mode === "enter" ? t("hostPair.enter.expiredBody") : t("hostPair.expired.body")}
          </Callout>
        ) : null}

        {phase === "failed" ? (
          <Callout icon={<TriangleAlert />} role="alert" title={t("hostPair.failed.title")} tone="danger">
            {t(pairingProblemKeys[problem])}
          </Callout>
        ) : null}

        {flow.actionError ? (
          <Callout role="alert" tone="danger">
            {t("hostPair.actionFailed")}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
