import { ChevronLeft, ChevronRight, ClipboardCopy } from "lucide-react";
import { useId, useState } from "react";

import type { WorkSummary } from "../../api/work";
import { Button } from "../../components/Button";
import { Card } from "../../components/Card";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { cx } from "../../lib/cx";
import { formatMessage, formatNumber } from "../../lib/format";
import { JobsTable } from "./JobsTable";
import type { JobsLogApi } from "./useJobsLog";
import { useJobsLog } from "./useJobsLog";
import { buildDiagnostics } from "./workModel";

export type TechnicalDetailsProps = {
  api: JobsLogApi;
  /** Polling interval for the open job list; `null` loads each page once. */
  pollMs?: number | null;
  summary: WorkSummary | null;
};

/** "Detalles técnicos (para soporte)": collapsed by default; the job list only loads while it is open. */
export function TechnicalDetails({ api, pollMs, summary }: TechnicalDetailsProps) {
  const [open, setOpen] = useState(false);
  const buttonId = useId();
  const panelId = useId();

  return (
    <Card as="section" padding="none">
      <h2>
        <button
          aria-controls={panelId}
          aria-expanded={open}
          className="focus-ring flex w-full items-center gap-2 rounded-lg px-5 py-4 text-left text-sm font-medium text-ink-muted transition-colors duration-150 hover:text-ink"
          id={buttonId}
          onClick={() => setOpen((current) => !current)}
          type="button"
        >
          <ChevronRight
            aria-hidden="true"
            className={cx("size-4 shrink-0 transition-transform duration-150", open && "rotate-90")}
          />
          {t("work.details.title")}
        </button>
      </h2>
      <section aria-labelledby={buttonId} className="border-t border-line px-5 py-4" hidden={!open} id={panelId}>
        {open ? <JobsLogPanel api={api} pollMs={pollMs} summary={summary} /> : null}
      </section>
    </Card>
  );
}

function JobsLogPanel({ api, pollMs, summary }: TechnicalDetailsProps) {
  const log = useJobsLog(api, pollMs);

  async function copyDiagnostics() {
    const copied = await copyText(buildDiagnostics(summary, log.jobs));
    showToast({
      message: t(copied ? "work.details.copied" : "work.details.copyFailed"),
      tone: copied ? "success" : "danger",
    });
  }

  return (
    <div className="grid gap-4">
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <p className="text-sm text-ink-muted">{t("work.details.body")}</p>
        <Button leadingIcon={<ClipboardCopy />} onClick={() => void copyDiagnostics()} size="sm">
          {t("work.details.copy")}
        </Button>
      </div>

      {log.error && log.jobs.length === 0 ? (
        <ErrorState body={t("jobs.error.body")} onRetry={() => void log.refresh()} />
      ) : null}
      {log.isLoading && log.jobs.length === 0 ? <LoadingState /> : null}
      {!log.isLoading && !log.error && log.jobs.length === 0 ? (
        <EmptyState body={t("work.details.emptyBody")} size="sm" title={t("work.details.emptyTitle")} />
      ) : null}
      {log.jobs.length > 0 ? (
        <JobsTable jobs={log.jobs} onRetry={(jobId) => void log.retry(jobId)} retryingJobId={log.retryingJobId} />
      ) : null}

      {log.hasNewer || log.hasOlder ? (
        <nav aria-label={t("work.details.pages")} className="flex items-center justify-between gap-3">
          <Button disabled={!log.hasNewer} leadingIcon={<ChevronLeft />} onClick={log.goNewer} size="sm">
            {t("work.details.newer")}
          </Button>
          <span className="text-sm tabular-nums text-ink-muted">
            {formatMessage("work.details.page", { page: formatNumber(log.page) })}
          </span>
          <Button disabled={!log.hasOlder} onClick={log.goOlder} size="sm" trailingIcon={<ChevronRight />}>
            {t("work.details.older")}
          </Button>
        </nav>
      ) : null}
    </div>
  );
}
