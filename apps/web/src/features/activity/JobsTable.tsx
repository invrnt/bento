import type { LucideIcon } from "lucide-react";
import {
  Activity,
  BookOpen,
  FileText,
  Film,
  HardDriveDownload,
  Image,
  ImageDown,
  RefreshCw,
  RotateCw,
  ScanText,
  Send,
  Sparkles,
  Tags,
} from "lucide-react";
import type { JobRecord, JobStatus, JobType } from "../../api/jobs";
import type { BadgeTone } from "../../components/Badge";
import { Badge } from "../../components/Badge";
import { Button } from "../../components/Button";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatDate, formatMessage } from "../../lib/format";

export type JobsTableProps = {
  jobs: JobRecord[];
  onRetry: (jobId: string) => void;
  retryingJobId?: string | null;
};

const statusTones: Record<JobStatus, { pulse: boolean; tone: BadgeTone }> = {
  failed: { pulse: false, tone: "danger" },
  queued: { pulse: false, tone: "neutral" },
  retrying: { pulse: false, tone: "warning" },
  running: { pulse: true, tone: "accent" },
  succeeded: { pulse: false, tone: "success" },
};

const statusLabels: Record<JobStatus, MessageKey> = {
  failed: "jobs.status.failed",
  queued: "jobs.status.queued",
  retrying: "jobs.status.retrying",
  running: "jobs.status.running",
  succeeded: "jobs.status.succeeded",
};

// `model_download` and `reembed` belong to smart search (Stage 24); their labels live with the feature.
const typeLabels: Record<JobType, MessageKey> = {
  embedding: "jobs.type.embedding",
  journal_export: "jobs.type.journal_export",
  metadata: "jobs.type.metadata",
  model_download: "smartSearch.job.model_download",
  ocr: "jobs.type.ocr",
  pdf_thumbnail: "jobs.type.pdf_thumbnail",
  reembed: "smartSearch.job.reembed",
  reindex: "jobs.type.reindex",
  takeout_import: "jobs.type.takeout_import",
  telegram_import: "jobs.type.telegram_import",
  text_extract: "jobs.type.text_extract",
  thumbnail: "jobs.type.thumbnail",
  video_thumbnail: "jobs.type.video_thumbnail",
};

const typeIcons: Record<JobType, LucideIcon> = {
  embedding: Sparkles,
  journal_export: BookOpen,
  metadata: Tags,
  model_download: HardDriveDownload,
  ocr: ScanText,
  pdf_thumbnail: FileText,
  reembed: Sparkles,
  reindex: RefreshCw,
  takeout_import: ImageDown,
  telegram_import: Send,
  text_extract: FileText,
  thumbnail: Image,
  video_thumbnail: Film,
};

const headerCellClasses = "h-10 px-4 text-left text-xs font-medium whitespace-nowrap text-ink-muted";
const cellClasses = "px-4 py-3 align-middle";

/** The raw background job list, for support: type, status, attempts, error and times. */
export function JobsTable({ jobs, onRetry, retryingJobId }: JobsTableProps) {
  return (
    <div className="overflow-x-auto rounded-md border border-line">
      <table className="w-full min-w-[52rem] border-collapse text-base">
        <caption className="sr-only">{t("jobs.table.caption")}</caption>
        <thead className="bg-subtle">
          <tr>
            <th className={headerCellClasses} scope="col">
              {t("jobs.field.type")}
            </th>
            <th className={headerCellClasses} scope="col">
              {t("jobs.field.status")}
            </th>
            <th className={headerCellClasses} scope="col">
              {t("jobs.field.attempts")}
            </th>
            <th className={headerCellClasses} scope="col">
              {t("jobs.field.error")}
            </th>
            <th className={headerCellClasses} scope="col">
              {t("jobs.field.created")}
            </th>
            <th className={headerCellClasses} scope="col">
              {t("jobs.field.updated")}
            </th>
            <th className={headerCellClasses} scope="col">
              <span className="sr-only">{t("common.retry")}</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {jobs.map((job) => (
            <JobRow isRetrying={retryingJobId === job.id} job={job} key={job.id} onRetry={onRetry} />
          ))}
        </tbody>
      </table>
    </div>
  );
}

type JobRowProps = {
  isRetrying: boolean;
  job: JobRecord;
  onRetry: (jobId: string) => void;
};

function JobRow({ isRetrying, job, onRetry }: JobRowProps) {
  const TypeIcon = typeIcons[job.type] ?? Activity;
  const status = statusTones[job.status] ?? { pulse: false, tone: "neutral" as const };
  const failed = job.status === "failed";

  return (
    <tr className="border-t border-line transition-colors duration-150 hover:bg-hover">
      <td className={cx(cellClasses, "whitespace-nowrap")}>
        <span className="flex items-center gap-2.5">
          <span
            aria-hidden="true"
            className="grid size-7 shrink-0 place-items-center rounded-sm bg-sunken text-ink-muted"
          >
            <TypeIcon className="size-3.5" />
          </span>
          <span className="font-medium text-ink">{t(typeLabels[job.type] ?? "common.unknown")}</span>
        </span>
      </td>
      <td className={cellClasses}>
        <Badge dot pulse={status.pulse} tone={status.tone}>
          {t(statusLabels[job.status] ?? "common.unknown")}
        </Badge>
      </td>
      <td className={cx(cellClasses, "whitespace-nowrap text-sm tabular-nums text-ink-muted")}>
        {job.attempts} / {job.max_attempts}
      </td>
      <td className={cx(cellClasses, "min-w-52 max-w-sm")}>
        {job.error ? (
          <span className={cx("line-clamp-2 text-sm", failed ? "text-danger-ink" : "text-ink-muted")}>
            {jobErrorLabel(job.error)}
          </span>
        ) : (
          <span className="text-sm text-ink-subtle">
            <span aria-hidden="true">—</span>
            <span className="sr-only">{t("common.unknown")}</span>
          </span>
        )}
      </td>
      <td className={cx(cellClasses, "whitespace-nowrap text-sm tabular-nums text-ink-muted")}>
        {formatJobDate(job.created_at)}
      </td>
      <td className={cx(cellClasses, "whitespace-nowrap text-sm tabular-nums text-ink-muted")}>
        {formatJobDate(job.updated_at)}
      </td>
      <td className={cx(cellClasses, "text-right")}>
        {failed ? (
          <Button
            aria-label={formatMessage("jobs.retry.aria", { id: job.id })}
            leadingIcon={<RotateCw />}
            loading={isRetrying}
            onClick={() => onRetry(job.id)}
            size="sm"
          >
            {isRetrying ? t("jobs.retry.pending") : t("common.retry")}
          </Button>
        ) : null}
      </td>
    </tr>
  );
}

/** Job errors are free text, except codes the backend sets for clients to localize. */
const errorLabels: Partial<Record<string, MessageKey>> = {
  job_abandoned_repeatedly: "jobs.error.abandonedRepeatedly",
};

function jobErrorLabel(error: string): string {
  const key = errorLabels[error];
  return key ? t(key) : error;
}

function formatJobDate(value: string): string {
  return formatDate(value, { dateStyle: "short", timeStyle: "short" }, t("common.unknown"));
}
