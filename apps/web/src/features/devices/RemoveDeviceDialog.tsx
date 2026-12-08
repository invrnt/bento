import { Trash2 } from "lucide-react";
import { useId } from "react";
import type { ApiClient } from "../../api/client";
import type { Device, DeviceRemoval } from "../../api/devices";
import { Badge } from "../../components/Badge";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Checkbox } from "../../components/Checkbox";
import { Dialog } from "../../components/Dialog";
import { Spinner } from "../../components/Spinner";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import { tf } from "../onboarding/format";
import { deviceDetails, sharedNames } from "./deviceLabels";
import { needsReview } from "./deviceModel";
import { useDeviceRemoval } from "./useDevices";

/** "¿Quitar «…»?": consequences, which devices keep access to the new key, then the removal. */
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
  const { busy, excluded, loadingPreview, preview, problem, recipients, remove, toggle, unticked } = removal;
  const keepTitleId = useId();
  const keepBodyId = useId();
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
      <div className="grid gap-5">
        <ul className="grid list-disc gap-2 pl-5">
          <li>{t("devices.remove.consequence.sync")}</li>
          <li>{t("devices.remove.consequence.local")}</li>
          <li>{t("devices.remove.consequence.kit")}</li>
        </ul>

        <fieldset aria-describedby={keepBodyId} aria-labelledby={keepTitleId} className="grid gap-2">
          <div>
            <h3 className="text-base font-semibold text-ink" id={keepTitleId}>
              {t("devices.remove.keepTitle")}
            </h3>
            <p className="mt-0.5 text-sm text-ink-muted" id={keepBodyId}>
              {t("devices.remove.keepBody")}
            </p>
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
          {recipients.length ? (
            <ul className="grid gap-1">
              {recipients.map((recipient) => (
                <li key={recipient.id}>
                  <Checkbox
                    checked={recipient.current || !unticked.has(recipient.id)}
                    description={
                      recipient.current ? (
                        t("devices.remove.thisDeviceKeeps")
                      ) : (
                        <span className="flex flex-wrap items-center gap-1.5">
                          {needsReview(recipient) ? (
                            <Badge dot tone="warning">
                              {t("devices.new")}
                            </Badge>
                          ) : null}
                          <span>{deviceDetails(recipient, isShared(recipient.name))}</span>
                        </span>
                      )
                    }
                    disabled={recipient.current || busy}
                    label={recipient.name}
                    onChange={(event) => toggle(recipient.id, event.target.checked)}
                  />
                </li>
              ))}
            </ul>
          ) : null}
        </fieldset>

        {excluded.length ? (
          <Callout
            role="status"
            title={formatPlural(excluded.length, {
              one: "devices.remove.excluded.one",
              other: "devices.remove.excluded.other",
            })}
            tone="warning"
          >
            {t("devices.remove.excluded.body")}
          </Callout>
        ) : null}

        {problem ? (
          <Callout role="alert" tone="danger">
            {t(problem === "exclusionInvalid" ? "devices.remove.exclusionInvalid" : "devices.remove.failed")}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}
