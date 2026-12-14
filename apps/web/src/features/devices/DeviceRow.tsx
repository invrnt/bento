import { Check, PencilLine, Trash2 } from "lucide-react";
import type { ApiClient } from "../../api/client";
import type { Device } from "../../api/devices";
import { Badge } from "../../components/Badge";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { IconButton } from "../../components/IconButton";
import { t } from "../../i18n/dictionary";
import { formatLongDate, tf } from "../onboarding/format";
import { deviceDetails, platformIcon } from "./deviceLabels";
import { needsReview } from "./deviceModel";
import { useDeviceRename, useDeviceReview } from "./useDevices";

/** One device: name, platform and last seen; inline rename, remove, and the review of a new device. */
export function DeviceRow({
  client,
  device,
  onRemove,
  onRenamed,
  onReviewed,
  showAdded,
}: {
  client: ApiClient;
  device: Device;
  onRemove: () => void;
  onRenamed: () => void;
  onReviewed: () => void;
  showAdded: boolean;
}) {
  const rename = useDeviceRename(client, device, onRenamed);
  const review = useDeviceReview(client, device, onReviewed);
  const Icon = platformIcon(device.platform);
  const trimmed = rename.name.trim();
  const isNew = needsReview(device);
  const editing = rename.editing;

  return (
    <li className="grid gap-3 px-4 py-4 sm:px-5">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
        <div className="flex min-w-0 flex-1 items-center gap-3.5">
          <span
            aria-hidden="true"
            className="grid size-10 shrink-0 place-items-center rounded-md bg-sunken text-ink-muted"
          >
            <Icon className="size-5" strokeWidth={1.75} />
          </span>
          {editing ? (
            <form
              className="flex min-w-0 flex-1 flex-wrap items-center gap-2"
              onKeyDown={(event) => {
                if (event.key === "Escape") {
                  event.stopPropagation();
                  rename.cancel();
                }
              }}
              onSubmit={(event) => {
                event.preventDefault();
                void rename.save();
              }}
            >
              <input
                aria-invalid={rename.failed || undefined}
                aria-label={t("devices.rename.label")}
                // biome-ignore lint/a11y/noAutofocus: the field is revealed by an explicit user action (inline edit) and must take focus
                autoFocus
                className="field min-w-0 flex-1 px-3"
                maxLength={64}
                onChange={(event) => rename.setName(event.target.value)}
                value={rename.name}
              />
              <Button disabled={!trimmed} loading={rename.saving} size="sm" type="submit" variant="primary">
                {t("devices.rename.save")}
              </Button>
              <Button onClick={rename.cancel} size="sm" variant="ghost">
                {t("setup.cancel")}
              </Button>
              {rename.failed ? (
                <p className="w-full text-xs font-medium text-danger-ink" role="alert">
                  {t("devices.rename.failed")}
                </p>
              ) : null}
            </form>
          ) : (
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="truncate text-base font-semibold text-ink">{device.name}</h3>
                {device.current ? <Badge tone="accent">{t("devices.thisDevice")}</Badge> : null}
                {isNew ? (
                  <Badge dot tone="warning">
                    {t("devices.new")}
                  </Badge>
                ) : null}
              </div>
              <p className="mt-0.5 text-sm text-ink-muted">{deviceDetails(device, showAdded)}</p>
            </div>
          )}
        </div>
        {editing ? null : (
          <div className="flex shrink-0 items-center gap-1 self-end sm:self-center">
            <IconButton
              icon={<PencilLine />}
              label={tf("devices.rename.action", { name: device.name })}
              onClick={rename.startEditing}
              tooltipAlign="end"
            />
            {device.current ? null : (
              <IconButton
                icon={<Trash2 />}
                label={tf("devices.remove.action", { name: device.name })}
                onClick={onRemove}
                tooltipAlign="end"
              />
            )}
          </div>
        )}
      </div>
      {isNew && !editing ? (
        <div className="grid gap-2 sm:ml-[3.375rem]">
          <Callout
            action={
              <>
                <Button
                  leadingIcon={<Check />}
                  loading={review.acknowledging}
                  onClick={() => void review.acknowledge()}
                  size="sm"
                >
                  {t("devices.review.mine")}
                </Button>
                <Button disabled={review.acknowledging} onClick={onRemove} size="sm" variant="danger-ghost">
                  {t("devices.review.unknown")}
                </Button>
              </>
            }
            tone="warning"
          >
            {tf("devices.review.body", { date: formatLongDate(device.added_at) })}
          </Callout>
          {review.failed ? (
            <p className="text-xs font-medium text-danger-ink" role="alert">
              {t("devices.review.failed")}
            </p>
          ) : null}
        </div>
      ) : null}
    </li>
  );
}
