import { Check, ChevronDown, Circle, Trash2 } from "lucide-react";
import { useId, useState } from "react";
import type { ApiClient } from "../../api/client";
import type { Device, DeviceRemoval, RemovalStep } from "../../api/devices";
import { Badge } from "../../components/Badge";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Checkbox } from "../../components/Checkbox";
import { Dialog } from "../../components/Dialog";
import { Spinner } from "../../components/Spinner";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { tf } from "../onboarding/format";
import { deviceDetails, sharedNames } from "./deviceLabels";
import { needsReview, otherDevices, REMOVAL_STEPS, removalStepState } from "./deviceModel";
import { useDeviceRemoval } from "./useDevices";

const STEP_LABELS: Record<RemovalStep, MessageKey> = {
  grants: "devices.remove.progress.grants",
  keys: "devices.remove.progress.keys",
  recovery_kit: "devices.remove.progress.recoveryKit",
};

/**
 * "¿Quitar «…»?": what happens, optionally other devices to remove at the same time (they would not get the new
 * keys), then the removal with its steps, since changing the keys takes a while.
 */
export function RemoveDeviceDialog({
  client,
  device,
  knownDevices,
  onClose,
  onRemoved,
}: {
  client: ApiClient;
  device: Device;
  knownDevices: Device[];
  onClose: () => void;
  onRemoved: (removal: DeviceRemoval) => void;
}) {
  const removal = useDeviceRemoval(client, device, onRemoved);
  const { busy, excluded, loadingPreview, preview, problem, recipients, remove, step, toggle, unticked } = removal;
  const others = otherDevices(recipients);
  const anyUnreviewed = others.some(needsReview);
  const [othersOpen, setOthersOpen] = useState(false);
  const showOthers = othersOpen || anyUnreviewed || excluded.length > 0;
  const othersId = useId();
  const isShared = sharedNames([device, ...knownDevices, ...recipients]);

  return (
    <Dialog
      actions={
        <>
          <Button disabled={busy} onClick={onClose} variant="ghost">
            {t("setup.cancel")}
          </Button>
          <Button
            disabled={loadingPreview}
            leadingIcon={<Trash2 />}
            loading={busy}
            onClick={() => void remove()}
            variant="danger"
          >
            {excluded.length
              ? tf("devices.remove.confirmMany", { count: excluded.length + 1 })
              : t("devices.remove.confirm")}
          </Button>
        </>
      }
      description={deviceDetails(device, true)}
      icon={<Trash2 />}
      onOpenChange={(open) => !open && !busy && onClose()}
      open
      size="lg"
      title={tf("devices.remove.title", { name: device.name })}
      tone="danger"
    >
      {busy ? (
        <RemovalProgress step={step} />
      ) : (
        <div className="grid gap-4">
          <div className="grid gap-2 text-base text-ink">
            <p>{t("devices.remove.summary")}</p>
            <p>{t("devices.remove.consequence.kit")}</p>
          </div>

          {loadingPreview ? (
            <p className="flex items-center gap-2 text-sm text-ink-muted" role="status">
              <Spinner className="size-3.5 text-accent-ink" />
              {t("devices.remove.keepLoading")}
            </p>
          ) : null}
          {preview.error && !preview.data ? (
            <Callout
              action={
                <Button onClick={() => void preview.refresh()} size="sm">
                  {t("common.retry")}
                </Button>
              }
              role="alert"
              tone="warning"
            >
              {t("devices.remove.keepFailed")}
            </Callout>
          ) : null}

          {others.length ? (
            <div className="grid gap-2 rounded-md border border-line p-3">
              <button
                aria-controls={othersId}
                aria-expanded={showOthers}
                className="flex items-center justify-between gap-2 text-left text-base font-semibold text-ink"
                disabled={anyUnreviewed || excluded.length > 0}
                onClick={() => setOthersOpen((open) => !open)}
                type="button"
              >
                {t("devices.remove.others.toggle")}
                {anyUnreviewed || excluded.length > 0 ? null : (
                  <ChevronDown
                    aria-hidden="true"
                    className={cx("size-4 shrink-0 text-ink-muted transition-transform", showOthers && "rotate-180")}
                  />
                )}
              </button>
              {showOthers ? (
                <fieldset className="grid gap-2" id={othersId}>
                  <legend className="text-sm text-ink-muted">{t("devices.remove.others.body")}</legend>
                  <ul className="grid gap-1">
                    {others.map((other) => (
                      <li key={other.id}>
                        <Checkbox
                          checked={unticked.has(other.id)}
                          description={
                            <span className="flex flex-wrap items-center gap-1.5">
                              {needsReview(other) ? (
                                <Badge dot tone="warning">
                                  {t("devices.new")}
                                </Badge>
                              ) : null}
                              <span>{deviceDetails(other, isShared(other.name))}</span>
                            </span>
                          }
                          label={other.name}
                          onChange={(event) => toggle(other.id, !event.target.checked)}
                        />
                      </li>
                    ))}
                  </ul>
                </fieldset>
              ) : null}
            </div>
          ) : null}

          {problem ? (
            <Callout role="alert" tone="danger">
              {t(problem === "exclusionInvalid" ? "devices.remove.exclusionInvalid" : "devices.remove.failed")}
            </Callout>
          ) : null}
        </div>
      )}
    </Dialog>
  );
}

/** The removal's steps: done, running (spinner) or still to come. */
export function RemovalProgress({ step }: { step: RemovalStep }) {
  return (
    <div className="grid gap-4" role="status">
      <ol className="grid gap-3">
        {REMOVAL_STEPS.map((item) => {
          const state = removalStepState(item, step);
          return (
            <li
              className={cx("flex items-center gap-3 text-base", state === "pending" ? "text-ink-muted" : "text-ink")}
              key={item}
            >
              <span aria-hidden="true" className="grid size-5 shrink-0 place-items-center">
                {state === "done" ? (
                  <Check className="size-4 text-success-ink" />
                ) : state === "running" ? (
                  <Spinner className="size-4 text-accent-ink" />
                ) : (
                  <Circle className="size-3 text-ink-subtle" />
                )}
              </span>
              <span>
                {t(STEP_LABELS[item])}
                {state === "done" ? <span className="sr-only"> ✓</span> : null}
              </span>
            </li>
          );
        })}
      </ol>
      <p className="text-sm text-ink-muted">{t("devices.remove.progress.hint")}</p>
    </div>
  );
}
