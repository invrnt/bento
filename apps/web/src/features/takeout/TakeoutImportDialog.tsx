import {
  ArrowLeft,
  ExternalLink,
  FileArchive,
  FolderOpen,
  ImageDown,
  Images,
  Pause,
  Play,
  RotateCw,
} from "lucide-react";
import { useEffect, useId, useRef } from "react";
import { personalSpaceId } from "../../api/spaces";
import type { TakeoutApi, TakeoutImport, TakeoutImportStatus, TakeoutPreview } from "../../api/takeout";
import { canRetryFailedTakeout, isUnfinishedTakeout } from "../../api/takeout";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { ProgressBar } from "../../components/ProgressBar";
import { LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { formatBytes, formatCount, formatMessage, formatPlural } from "../../lib/format";
import { navigateToSpace } from "../../lib/navigation";
import {
  entryName,
  takeoutDone,
  takeoutPercent,
  takeoutReasonKey,
  takeoutStatusKeys,
  takeoutSummary,
} from "./takeoutModel";
import type { TakeoutImportState, TakeoutPickers } from "./useTakeoutImport";
import { useTakeoutImport } from "./useTakeoutImport";

export const takeoutUrl = "https://takeout.google.com";
const photosHref = "/photos";

/** A Takeout goes to Mi espacio, whatever the space on screen. */
const openPersonal = (href: string) => navigateToSpace(personalSpaceId, href);

export type TakeoutImportDialogProps = {
  api?: TakeoutApi;
  onClose: () => void;
  onNavigate?: (href: string) => void;
  open: boolean;
  pickers?: TakeoutPickers;
  pollIntervalMs?: number;
};

/**
 * "Importar desde Google Fotos": how to get a Takeout, pick the zips or a folder, preview, then follow the import.
 * The dialog can be closed at any time; opening it again shows an unfinished import.
 */
export function TakeoutImportDialog({ open, ...props }: TakeoutImportDialogProps) {
  return open ? <TakeoutDialogBody {...props} /> : null;
}

function TakeoutDialogBody({
  api,
  onClose,
  onNavigate = openPersonal,
  pickers,
  pollIntervalMs,
}: Omit<TakeoutImportDialogProps, "open">) {
  const state = useTakeoutImport({ api, pickers, pollIntervalMs });
  const { step } = state;
  const stepRef = useRef<HTMLDivElement | null>(null);

  // The button that was pressed may be gone after a step change: keep keyboard focus inside the dialog.
  useEffect(() => {
    if (step === "loading") return;
    const active = document.activeElement;
    if (!active || active === document.body || !active.isConnected) stepRef.current?.focus();
  }, [step]);

  return (
    <Dialog
      actions={
        <DialogActions
          onClose={onClose}
          onViewPhotos={() => {
            onClose();
            onNavigate(photosHref);
          }}
          state={state}
        />
      }
      description={t("takeout.description")}
      icon={<ImageDown />}
      onOpenChange={(isOpen) => {
        if (!isOpen) onClose();
      }}
      open
      size="lg"
      title={t("takeout.title")}
    >
      <div className="grid gap-4 outline-none" ref={stepRef} tabIndex={-1}>
        {step === "loading" ? <LoadingState className="min-h-48" /> : null}
        {step === "choose" ? <ChooseStep state={state} /> : null}
        {step === "previewing" ? <LoadingState className="min-h-48" label={t("takeout.previewing")} /> : null}
        {(step === "preview" || step === "starting") && state.preview ? (
          <PreviewStep paths={state.paths} preview={state.preview} />
        ) : null}
        {step === "progress" && state.current ? <ProgressStep item={state.current} /> : null}
        {state.error ? (
          <Callout role="alert" tone="danger">
            {formatMessage(state.error, state.errorParams)}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}

function DialogActions({
  onClose,
  onViewPhotos,
  state,
}: {
  onClose: () => void;
  onViewPhotos: () => void;
  state: TakeoutImportState;
}) {
  const { acting, current, step } = state;
  const closeButton = (label = t("takeout.close")) => (
    <Button onClick={onClose} variant="ghost">
      {label}
    </Button>
  );

  if (step === "preview" || step === "starting") {
    const empty = state.preview ? state.preview.photos + state.preview.videos === 0 : true;
    return (
      <>
        <Button
          className="mr-auto"
          disabled={step === "starting"}
          leadingIcon={<ArrowLeft />}
          onClick={state.back}
          variant="ghost"
        >
          {t("takeout.back")}
        </Button>
        {closeButton(t("takeout.cancel"))}
        <Button
          data-autofocus
          disabled={empty}
          leadingIcon={<ImageDown />}
          loading={step === "starting"}
          onClick={() => void state.start()}
          variant="primary"
        >
          {t("takeout.start")}
        </Button>
      </>
    );
  }

  if (step === "progress" && current) {
    const busy = acting !== null;
    const stop = (
      <Button
        className="mr-auto"
        disabled={busy && acting !== "cancel"}
        loading={acting === "cancel"}
        onClick={() => void state.act("cancel")}
        variant="danger-ghost"
      >
        {t("takeout.stop")}
      </Button>
    );
    const retryFailed = canRetryFailedTakeout(current) ? (
      <Button
        disabled={busy && acting !== "retry-failed"}
        leadingIcon={<RotateCw />}
        loading={acting === "retry-failed"}
        onClick={() => void state.act("retry-failed")}
        variant="secondary"
      >
        {formatPlural(
          current.failed,
          { one: "takeout.retryFailed.one", other: "takeout.retryFailed.other" },
          { count: formatCount(current.failed) },
        )}
      </Button>
    ) : null;
    switch (current.status) {
      case "planning":
        // The engine refuses a pause while it plans: only cancel.
        return (
          <>
            {stop}
            {closeButton()}
          </>
        );
      case "importing":
        return (
          <>
            {stop}
            {closeButton()}
            {retryFailed}
            <Button
              disabled={busy && acting !== "pause"}
              leadingIcon={<Pause />}
              loading={acting === "pause"}
              onClick={() => void state.act("pause")}
            >
              {t("takeout.pause")}
            </Button>
          </>
        );
      case "paused":
      case "source_missing":
        return (
          <>
            {stop}
            {closeButton()}
            {retryFailed}
            <Button
              disabled={busy && acting !== "resume"}
              leadingIcon={current.status === "paused" ? <Play /> : <RotateCw />}
              loading={acting === "resume"}
              onClick={() => void state.act("resume")}
              variant="primary"
            >
              {current.status === "paused" ? t("takeout.resume") : t("takeout.retry")}
            </Button>
          </>
        );
      case "done":
        return (
          <>
            {closeButton()}
            {retryFailed}
            <Button data-autofocus leadingIcon={<Images />} onClick={onViewPhotos} variant="primary">
              {t("takeout.viewPhotos")}
            </Button>
          </>
        );
      default:
        return (
          <>
            {closeButton()}
            <Button onClick={state.back} variant="secondary">
              {t("takeout.again")}
            </Button>
          </>
        );
    }
  }

  return closeButton(t("takeout.cancel"));
}

function ChooseStep({ state }: { state: TakeoutImportState }) {
  const headingId = useId();
  return (
    <>
      <section aria-labelledby={headingId} className="grid gap-2">
        <h3 className="text-base font-semibold text-ink" id={headingId}>
          {t("takeout.how.title")}
        </h3>
        <ol className="grid list-decimal gap-1.5 pl-5 text-base text-ink-muted marker:text-ink-subtle">
          <li>
            {t("takeout.how.open")}{" "}
            <a
              aria-label={t("takeout.how.linkLabel")}
              className="focus-ring inline-flex items-center gap-1 rounded-xs font-medium text-accent-ink underline-offset-2 hover:underline"
              href={takeoutUrl}
              onClick={(event) => {
                if (state.openTakeout()) event.preventDefault();
              }}
              rel="noopener noreferrer"
              target="_blank"
            >
              takeout.google.com
              <ExternalLink aria-hidden="true" className="size-3.5" />
            </a>
          </li>
          <li>{t("takeout.how.choose")}</li>
          <li>{t("takeout.how.download")}</li>
        </ol>
      </section>
      {state.canPick ? (
        <div className="flex flex-wrap gap-2">
          <Button leadingIcon={<FileArchive />} onClick={() => void state.pickZips()} variant="primary">
            {t("takeout.pick.zips")}
          </Button>
          <Button leadingIcon={<FolderOpen />} onClick={() => void state.pickFolder()}>
            {t("takeout.pick.folder")}
          </Button>
        </div>
      ) : (
        <Callout tone="info">{t("takeout.desktopOnly")}</Callout>
      )}
    </>
  );
}

function PreviewStep({ paths, preview }: { paths: string[]; preview: TakeoutPreview }) {
  const stats: Array<{ label: string; value: string }> = [
    { label: t("takeout.preview.photos"), value: formatCount(preview.photos) },
    { label: t("takeout.preview.videos"), value: formatCount(preview.videos) },
    { label: t("takeout.preview.albums"), value: formatCount(preview.albums.length) },
    { label: t("takeout.preview.favorites"), value: formatCount(preview.favorites) },
    { label: t("takeout.preview.withLocation"), value: formatCount(preview.with_location) },
    { label: t("takeout.preview.size"), value: formatBytes(preview.total_bytes) },
  ];
  const empty = preview.photos + preview.videos === 0;
  const headingId = useId();

  return (
    <section aria-labelledby={headingId} className="grid gap-3">
      <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
        <h3 className="text-base font-semibold text-ink" id={headingId}>
          {t("takeout.preview.label")}
        </h3>
        <span className="text-sm tabular-nums text-ink-subtle" title={paths.join("\n")}>
          {formatPlural(paths.length, { one: "takeout.preview.sources.one", other: "takeout.preview.sources.other" })}
        </span>
      </div>
      <dl className="grid grid-cols-2 gap-2 sm:grid-cols-3">
        {stats.map((stat) => (
          <div className="rounded-lg border border-line bg-subtle px-3 py-2.5" key={stat.label}>
            <dt className="text-sm text-ink-muted">{stat.label}</dt>
            <dd className="mt-0.5 text-lg font-semibold tabular-nums text-ink">{stat.value}</dd>
          </div>
        ))}
      </dl>
      {empty ? <Callout tone="warning">{t("takeout.preview.empty")}</Callout> : null}
      {preview.skipped_trash > 0 ? (
        <p className="text-sm text-ink-muted">
          {formatPlural(
            preview.skipped_trash,
            { one: "takeout.preview.trash.one", other: "takeout.preview.trash.other" },
            { count: formatCount(preview.skipped_trash) },
          )}
        </p>
      ) : null}
      <p className="text-sm text-ink-subtle">{t("takeout.preview.noDuplicates")}</p>
    </section>
  );
}

function ProgressStep({ item }: { item: TakeoutImport }) {
  const unfinished = isUnfinishedTakeout(item.status);
  const planning = item.status === "planning";
  const reasonKey = takeoutReasonKey(item);
  const headingId = useId();

  return (
    <section aria-labelledby={headingId} className="grid gap-3">
      <h3 aria-live="polite" className="text-base font-semibold text-ink" id={headingId}>
        {t(takeoutStatusKeys[item.status])}
      </h3>
      <div className="grid gap-1.5">
        {planning ? (
          <IndeterminateBar label={t("takeout.progress.label")} />
        ) : (
          <ProgressBar
            label={t("takeout.progress.label")}
            tone={progressTone(item.status)}
            value={takeoutPercent(item)}
          />
        )}
        {planning ? null : (
          <div className="flex flex-wrap justify-between gap-x-3 text-sm tabular-nums text-ink-muted">
            <span>
              {formatMessage("takeout.progress.count", {
                done: formatCount(takeoutDone(item)),
                total: formatCount(item.total),
              })}
            </span>
            {item.current && unfinished ? (
              <span className="min-w-0 max-w-full truncate text-ink-subtle" title={item.current}>
                {formatMessage("takeout.progress.current", { name: entryName(item.current) })}
              </span>
            ) : null}
          </div>
        )}
      </div>
      {item.status === "source_missing" ? (
        <Callout role="alert" tone="warning">
          {t("takeout.sourceMissing.body")}
        </Callout>
      ) : null}
      {reasonKey ? (
        <Callout role="alert" tone={item.status === "failed" ? "danger" : "warning"}>
          {t(reasonKey)}
        </Callout>
      ) : null}
      {unfinished ? (
        <p className="text-sm text-ink-subtle">{t("takeout.cancelHint")}</p>
      ) : (
        <Callout tone={item.failed > 0 || item.status !== "done" ? "neutral" : "success"}>
          {takeoutSummary(item)}
        </Callout>
      )}
      {item.errors.length > 0 ? <ErrorList errors={item.errors} /> : null}
    </section>
  );
}

function progressTone(status: TakeoutImportStatus): "accent" | "danger" | "neutral" | "success" {
  if (status === "failed") return "danger";
  if (status === "done") return "success";
  return status === "planning" || status === "importing" ? "accent" : "neutral";
}

/** The plan has no total yet: a bar that moves without a value (screen readers hear no percentage). */
function IndeterminateBar({ label }: { label: string }) {
  return (
    <div aria-label={label} className="h-1.5 w-full overflow-hidden rounded-full bg-sunken" role="progressbar">
      <div className="h-full w-1/3 animate-pulse rounded-full bg-accent motion-reduce:animate-none" />
    </div>
  );
}

function ErrorList({ errors }: { errors: TakeoutImport["errors"] }) {
  return (
    <details className="group rounded-lg border border-line">
      <summary className="focus-ring cursor-pointer rounded-lg px-3 py-2 text-sm font-medium text-ink">
        {t("takeout.errors.title")}
      </summary>
      <ul className="max-h-40 overflow-y-auto border-t border-line px-3 py-2 font-mono text-xs text-ink-muted">
        {errors.map((entry) => (
          <li className="truncate py-0.5" key={entry.path} title={`${entry.path} (${entry.error})`}>
            {entry.path}
          </li>
        ))}
      </ul>
    </details>
  );
}
