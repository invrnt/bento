import { Upload, X } from "lucide-react";

import { IconButton } from "../../components/IconButton";
import { ProgressBar } from "../../components/ProgressBar";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import type { UploadProgress, UploadSummary } from "./folderUpload";
import { UploadSkippedNotice } from "./UploadSkippedNotice";
import type { DriveUpload } from "./useDriveUpload";

export function DropOverlay({ destination = null }: { destination?: string | null }) {
  return (
    <div
      aria-live="assertive"
      className="pointer-events-none absolute inset-0 z-40 grid animate-fade-in place-items-center rounded-xl border-2 border-dashed border-accent bg-accent-soft/90 p-8 text-center backdrop-blur-sm"
      role="status"
    >
      <div className="flex max-w-sm animate-pop-in flex-col items-center">
        <span className="grid size-16 place-items-center rounded-xl bg-accent text-on-accent shadow-lg">
          <Upload aria-hidden="true" className="size-7" />
        </span>
        <p className="mt-5 text-xl font-semibold tracking-tight text-ink">{t("drive.upload.dropTitle")}</p>
        <p className="mt-1.5 text-base text-ink-muted">{t("drive.upload.dropBody")}</p>
        {destination ? <p className="mt-3 text-base font-medium text-accent-ink">{destination}</p> : null}
      </div>
    </div>
  );
}

/** The hidden file and folder pickers behind "Subir" and "Subir carpeta". */
export function UploadInputs({ upload }: { upload: DriveUpload }) {
  return (
    <>
      <input
        aria-hidden="true"
        className="hidden"
        data-testid="drive-file-input"
        disabled={upload.uploading}
        multiple
        onChange={(event) => {
          const files = Array.from(event.currentTarget.files ?? []);
          event.currentTarget.value = "";
          upload.uploadFiles(files);
        }}
        ref={upload.fileInputRef}
        tabIndex={-1}
        type="file"
      />
      <input
        aria-hidden="true"
        className="hidden"
        data-testid="drive-folder-input"
        disabled={upload.uploading}
        multiple
        onChange={(event) => {
          const files = Array.from(event.currentTarget.files ?? []);
          event.currentTarget.value = "";
          upload.uploadFiles(files);
        }}
        ref={(element) => {
          upload.folderInputRef.current = element;
          element?.setAttribute("webkitdirectory", "");
          element?.setAttribute("directory", "");
        }}
        tabIndex={-1}
        type="file"
      />
    </>
  );
}

export function UploadStatusPanel({
  destination = null,
  error,
  onDismiss,
  progress,
  summary,
}: {
  /** "Se guardará en Familia", while files go up. */
  destination?: string | null;
  error: string | null;
  onDismiss: () => void;
  progress: UploadProgress | null;
  summary: UploadSummary | null;
}) {
  if (!progress && !summary && !error) {
    return null;
  }

  const percent = progress
    ? progress.phase === "preparing"
      ? 8
      : progress.totalFiles > 0
        ? Math.round((progress.completedFiles / progress.totalFiles) * 100)
        : 100
    : 100;
  const failed = Boolean(error || summary?.failures.length);
  const title = progress
    ? progress.phase === "preparing"
      ? t("drive.upload.preparing")
      : t("drive.upload.uploading")
    : error
      ? t("drive.upload.failed")
      : t("drive.upload.complete");

  return (
    <section
      aria-live="polite"
      className="fixed inset-x-3 bottom-3 z-30 animate-slide-up rounded-xl border border-line bg-raised p-4 shadow-lg sm:inset-x-auto sm:bottom-5 sm:right-5 sm:w-80"
      data-corner-tray
      role={error ? "alert" : "status"}
    >
      <div className="flex items-start gap-3">
        <span
          aria-hidden="true"
          className={cx(
            "grid size-8 shrink-0 place-items-center rounded-md [&_svg]:size-4",
            failed
              ? "bg-danger-soft text-danger-ink"
              : progress
                ? "bg-accent-soft text-accent-ink"
                : "bg-success-soft text-success-ink",
          )}
        >
          <Upload />
        </span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center justify-between gap-3">
            <h2 className="truncate text-base font-semibold text-ink">{title}</h2>
            {progress ? <span className="text-sm font-medium tabular-nums text-accent-ink">{percent}%</span> : null}
          </div>
          {progress && destination ? <p className="mt-0.5 text-sm text-ink-muted">{destination}</p> : null}
          {progress ? (
            <>
              <ProgressBar className="mt-2.5" label={t("drive.upload.progressLabel")} value={percent} />
              <p className="mt-2 truncate font-mono text-xs text-ink-subtle">
                {progress.phase === "preparing"
                  ? `${progress.totalDirectories} ${t("drive.upload.foldersToCreate")}`
                  : `${progress.completedFiles} ${t("drive.upload.of")} ${progress.totalFiles} · ${progress.currentPath ?? ""}`}
              </p>
            </>
          ) : null}
          {summary ? (
            <p className="mt-1 text-sm text-ink-muted">
              {summary.uploaded} {t("drive.upload.uploadedCount")} · {summary.skippedDuplicates}{" "}
              {t("drive.upload.duplicateCount")} · {summary.failures.length} {t("drive.upload.failedCount")}
            </p>
          ) : null}
          <UploadSkippedNotice skipped={summary?.excluded} />
          {error ? <p className="mt-1 text-sm text-danger-ink">{error}</p> : null}
          {summary?.failures.slice(0, 3).map((failure) => (
            <p className="mt-1 truncate font-mono text-xs text-danger-ink" key={failure.relativePath}>
              {failure.relativePath}: {failure.error.message}
            </p>
          ))}
        </div>
        {!progress ? (
          <IconButton className="-mr-1.5 -mt-1" icon={<X />} label={t("common.close")} onClick={onDismiss} size="sm" />
        ) : null}
      </div>
    </section>
  );
}
