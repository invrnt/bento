import { CircleAlert, CircleCheck, X } from "lucide-react";

import type { PhotoAsset } from "../../../api/photos";
import { Button } from "../../../components/Button";
import { IconButton } from "../../../components/IconButton";
import { ProgressBar } from "../../../components/ProgressBar";
import { Spinner } from "../../../components/Spinner";
import { t } from "../../../i18n/dictionary";
import { formatMessage, formatNumber, formatPlural } from "../../../lib/format";
import type { UploadItem } from "./useUploadQueue";

export type UploadTrayProps = {
  /** "Se guardará en Familia", while files go up. */
  destination?: string | null;
  items: UploadItem[];
  onClose: () => void;
  onRetry: () => void;
  onShow: (asset: PhotoAsset) => void;
};

/** Bottom-right progress card for manual uploads, with the duplicate summary when done. */
export function UploadTray({ destination = null, items, onClose, onRetry, onShow }: UploadTrayProps) {
  if (items.length === 0) return null;

  const total = items.length;
  const finished = items.filter(
    (item) => item.status === "done" || item.status === "duplicate" || item.status === "failed",
  ).length;
  const duplicates = items.filter((item) => item.status === "duplicate").length;
  const failed = items.filter((item) => item.status === "failed").length;
  const uploaded = items.filter((item) => item.status === "done");
  const busy = finished < total;
  const firstNew = uploaded[0]?.asset ?? items.find((item) => item.asset)?.asset ?? null;

  return (
    <section
      aria-label={t("photos.upload.trayLabel")}
      className="fixed bottom-4 right-4 z-50 grid w-[min(22rem,calc(100vw-2rem))] gap-3 rounded-xl border border-line bg-raised p-4 shadow-lg"
      data-corner-tray
    >
      <div className="flex items-start gap-3">
        <span aria-hidden="true" className="mt-0.5 text-ink-muted">
          {busy ? (
            <Spinner />
          ) : failed > 0 ? (
            <CircleAlert className="size-4 text-danger-ink" />
          ) : (
            <CircleCheck className="size-4 text-success-ink" />
          )}
        </span>
        <div aria-live="polite" className="grid min-w-0 flex-1 gap-0.5">
          <p className="text-base font-medium text-ink">
            {busy
              ? formatMessage("photos.upload.progress", { done: formatNumber(finished), total: formatNumber(total) })
              : formatPlural(uploaded.length, { one: "photos.upload.done.one", other: "photos.upload.done.other" })}
          </p>
          {busy && destination ? <p className="text-sm text-ink-muted">{destination}</p> : null}
          {duplicates > 0 ? (
            <p className="text-sm text-ink-muted">
              {formatMessage("photos.upload.duplicates", { count: formatNumber(duplicates) })}
            </p>
          ) : null}
          {failed > 0 ? (
            <p className="text-sm text-danger-ink">
              {formatPlural(failed, { one: "photos.upload.failed.one", other: "photos.upload.failed.other" })}
            </p>
          ) : null}
        </div>
        <IconButton disabled={busy} icon={<X />} label={t("photos.upload.close")} onClick={onClose} size="sm" />
      </div>
      {busy ? <ProgressBar label={t("photos.upload.trayLabel")} value={(finished / total) * 100} /> : null}
      {!busy ? (
        <div className="flex flex-wrap justify-end gap-2">
          {failed > 0 ? (
            <Button onClick={onRetry} size="sm" variant="secondary">
              {t("common.retry")}
            </Button>
          ) : null}
          {firstNew ? (
            <Button onClick={() => onShow(firstNew)} size="sm" variant="secondary">
              {t("photos.upload.show")}
            </Button>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}
