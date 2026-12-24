import { ChevronDown, ChevronUp, CircleAlert, CircleCheck, FolderOpen, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { IconButton } from "../../components/IconButton";
import { ProgressBar } from "../../components/ProgressBar";
import { Spinner } from "../../components/Spinner";
import { type MessageKey, t } from "../../i18n/dictionary";
import { formatBytes, formatMessage, formatNumber, formatPlural } from "../../lib/format";
import { type DownloadEntry, desktopDownloads } from "./assetDownloads";
import { downloadPercent, isRunningDownload, summarizeDownloads } from "./downloadsModel";
import { useDesktopDownloads } from "./useDesktopDownloads";

const ERROR_KEYS: Record<string, MessageKey> = {
  disk_full: "downloads.error.disk_full",
  name_conflict: "downloads.error.name_conflict",
  not_found: "downloads.error.not_found",
  not_writable: "downloads.error.not_writable",
};

/** Desktop only: bottom-right card with the progress of every file being saved to the computer. */
export function DownloadsTray() {
  const entries = useDesktopDownloads();
  return <DownloadsTrayView entries={entries} />;
}

export function DownloadsTrayView({ entries }: { entries: DownloadEntry[] }) {
  const [collapsed, setCollapsed] = useState(false);
  const seen = useRef(new Set<string>());

  // A new download opens the card again.
  useEffect(() => {
    let added = false;
    for (const entry of entries) {
      if (!seen.current.has(entry.id)) {
        seen.current.add(entry.id);
        added = true;
      }
    }
    if (added) setCollapsed(false);
  }, [entries]);

  if (entries.length === 0) return null;
  const summary = summarizeDownloads(entries);
  const title = summary.busy
    ? formatMessage("downloads.progress", {
        done: formatNumber(Math.min(summary.finished + 1, summary.total)),
        total: formatNumber(summary.total),
      })
    : summary.completed > 0
      ? formatPlural(summary.completed, { one: "downloads.done.one", other: "downloads.done.other" })
      : summary.failed > 0
        ? formatPlural(summary.failed, { one: "downloads.failed.one", other: "downloads.failed.other" })
        : t("downloads.cancelledSummary");

  return (
    <section
      aria-label={t("downloads.trayLabel")}
      className="fixed bottom-4 right-4 z-50 grid w-[min(24rem,calc(100vw-2rem))] gap-3 rounded-xl border border-line bg-raised p-4 shadow-lg"
      data-corner-tray
    >
      <div className="flex items-start gap-3">
        <span aria-hidden="true" className="mt-0.5 text-ink-muted">
          {summary.busy ? (
            <Spinner />
          ) : summary.failed > 0 ? (
            <CircleAlert className="size-4 text-danger-ink" />
          ) : (
            <CircleCheck className="size-4 text-success-ink" />
          )}
        </span>
        <div aria-live="polite" className="grid min-w-0 flex-1 gap-0.5">
          <p className="text-base font-medium text-ink">{title}</p>
          {!summary.busy && summary.completed > 0 && summary.failed > 0 ? (
            <p className="text-sm text-danger-ink">
              {formatPlural(summary.failed, { one: "downloads.failed.one", other: "downloads.failed.other" })}
            </p>
          ) : null}
        </div>
        <IconButton
          aria-expanded={!collapsed}
          icon={collapsed ? <ChevronUp /> : <ChevronDown />}
          label={collapsed ? t("downloads.expand") : t("downloads.collapse")}
          onClick={() => setCollapsed((value) => !value)}
          size="sm"
        />
        <IconButton
          disabled={summary.busy}
          icon={<X />}
          label={t("downloads.close")}
          onClick={() => void desktopDownloads()?.clear()}
          size="sm"
        />
      </div>
      {summary.busy ? (
        summary.percent === null ? (
          <div aria-hidden="true" className="h-1.5 w-full overflow-hidden rounded-full bg-sunken">
            <div className="h-full w-1/3 animate-pulse rounded-full bg-accent" />
          </div>
        ) : (
          <ProgressBar label={t("downloads.trayLabel")} value={summary.percent} />
        )
      ) : null}
      {collapsed ? null : (
        <ul className="-mx-1 grid max-h-64 gap-1 overflow-y-auto px-1">
          {entries.map((entry) => (
            <DownloadRow entry={entry} key={entry.id} />
          ))}
        </ul>
      )}
    </section>
  );
}

function DownloadRow({ entry }: { entry: DownloadEntry }) {
  const percent = downloadPercent(entry);
  const running = isRunningDownload(entry);

  return (
    <li className="grid gap-1 rounded-md px-2 py-1.5 hover:bg-subtle">
      <div className="flex items-center gap-2">
        <div className="grid min-w-0 flex-1 gap-0.5">
          <p className="truncate text-sm font-medium text-ink" title={entry.name}>
            {entry.name}
          </p>
          <p className={entry.state === "failed" ? "text-xs text-danger-ink" : "text-xs text-ink-muted"}>
            {rowStatus(entry)}
          </p>
        </div>
        {running ? (
          <IconButton
            icon={<X />}
            label={formatMessage("downloads.cancel", { name: entry.name })}
            onClick={() => void desktopDownloads()?.cancel(entry.id)}
            size="sm"
          />
        ) : null}
        {entry.state === "completed" ? (
          <IconButton
            icon={<FolderOpen />}
            label={formatMessage("downloads.showInFolder", { name: entry.name })}
            onClick={() => void desktopDownloads()?.showInFolder(entry.id)}
            size="sm"
          />
        ) : null}
      </div>
      {entry.state === "downloading" && percent !== null ? <ProgressBar value={percent} /> : null}
    </li>
  );
}

function rowStatus(entry: DownloadEntry): string {
  switch (entry.state) {
    case "queued":
      return t("downloads.state.queued");
    case "preparing":
      return t("downloads.state.preparing");
    case "downloading":
      return entry.totalBytes === null
        ? formatMessage("downloads.state.downloadingUnknown", { done: formatBytes(entry.receivedBytes) })
        : formatMessage("downloads.state.downloading", {
            done: formatBytes(entry.receivedBytes),
            total: formatBytes(entry.totalBytes),
          });
    case "completed":
      return formatMessage("downloads.state.completed", { size: formatBytes(entry.totalBytes ?? entry.receivedBytes) });
    case "cancelled":
      return t("downloads.state.cancelled");
    default:
      return t(ERROR_KEYS[entry.error ?? ""] ?? "downloads.error.failed");
  }
}
