import type { LucideIcon } from "lucide-react";
import {
  Check,
  CloudDownload,
  CloudUpload,
  FileWarning,
  Image,
  RefreshCw,
  RotateCw,
  ScanText,
  Sparkles,
  Trash2,
} from "lucide-react";
import type { TransferStats } from "../../api/activity";
import { assetThumbnailUrl } from "../../api/photos";
import type { WorkAttentionItem, WorkGroup, WorkGroupId } from "../../api/work";
import { Badge } from "../../components/Badge";
import { Button } from "../../components/Button";
import { Card } from "../../components/Card";
import { ProgressBar } from "../../components/ProgressBar";
import { Thumbnail } from "../../components/Thumbnail";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatMessage } from "../../lib/format";
import { describeUploads } from "./uploadModel";
import {
  attentionFileName,
  describeGroupProgress,
  groupName,
  groupPercent,
  groupTitle,
  workErrorText,
} from "./workModel";

export const groupIcons: Record<WorkGroupId, LucideIcon> = {
  downloads: CloudDownload,
  smart_search: Sparkles,
  sync: RefreshCw,
  text_extraction: ScanText,
  thumbnails: Image,
  trash: Trash2,
  uploads: CloudUpload,
};

export type InProgressSectionProps = {
  allPaused: boolean;
  /** A job failed for lack of disk space: the uploads row says so instead of "preparing". */
  diskFull?: boolean;
  groups: WorkGroup[];
  /** `/activity` upload stats (speed, bytes, current file, Telegram wait); null while not loaded. */
  uploads?: TransferStats | null;
};

/** "En curso": one row per active or paused group, with a real progress bar. No per-group pause. */
export function InProgressSection({ allPaused, diskFull = false, groups, uploads = null }: InProgressSectionProps) {
  if (groups.length === 0) {
    return null;
  }

  return (
    <Card aria-labelledby="work-in-progress-title" as="section" padding="md">
      <SectionTitle id="work-in-progress-title">{t("work.section.inProgress")}</SectionTitle>
      <ul className="divide-y divide-line">
        {groups.map((group) =>
          group.id === "uploads" ? (
            <UploadRow allPaused={allPaused} diskFull={diskFull} group={group} key={group.id} stats={uploads} />
          ) : (
            <GroupRow allPaused={allPaused} group={group} key={group.id} />
          ),
        )}
      </ul>
    </Card>
  );
}

function GroupRow({ allPaused, group }: { allPaused: boolean; group: WorkGroup }) {
  const Icon = groupIcons[group.id];
  const percent = groupPercent(group);
  const paused = group.state === "paused";
  const title = groupTitle(group.id);

  return (
    <li className="grid gap-2 py-3.5 first:pt-1 last:pb-0" data-group={group.id}>
      <div className="flex items-center gap-3">
        <span
          aria-hidden="true"
          className="grid size-8 shrink-0 place-items-center rounded-md bg-sunken text-ink-muted [&_svg]:size-4"
        >
          <Icon />
        </span>
        <div className="min-w-0 flex-1">
          <h3 className="text-base font-semibold text-ink">{title}</h3>
          <p className="text-sm tabular-nums text-ink-muted">{describeGroupProgress(group, allPaused)}</p>
          {group.current_item && !paused ? (
            <p className="truncate text-xs text-ink-subtle">
              {formatMessage("work.progress.current", { item: group.current_item })}
            </p>
          ) : null}
        </div>
        {paused ? <Badge tone="warning">{t("work.group.paused")}</Badge> : null}
      </div>
      {percent !== null ? (
        <div className="pl-11">
          <ProgressBar
            label={formatMessage("work.progress.label", { group: title })}
            tone={paused ? "neutral" : "accent"}
            value={percent}
          />
        </div>
      ) : null}
    </li>
  );
}

/**
 * Uploads: files and bytes, speed and time left, a badge that says whether they move (or wait for Telegram, ran out
 * of disk, or stalled), and the file going up now with its own bar.
 */
function UploadRow({
  allPaused,
  diskFull,
  group,
  stats,
}: {
  allPaused: boolean;
  diskFull: boolean;
  group: WorkGroup;
  stats: TransferStats | null;
}) {
  const Icon = groupIcons.uploads;
  const view = describeUploads(group, stats, { allPaused, diskFull });
  const title = groupTitle(group.id);
  const moving = view.state === "moving" || view.state === "preparing" || view.state === "unknown";

  return (
    <li className="grid gap-2 py-3.5 first:pt-1 last:pb-0" data-group={group.id} data-state={view.state}>
      <div className="flex items-start gap-3">
        <span
          aria-hidden="true"
          className="grid size-8 shrink-0 place-items-center rounded-md bg-sunken text-ink-muted [&_svg]:size-4"
        >
          <Icon />
        </span>
        <div className="min-w-0 flex-1">
          <h3 className="text-base font-semibold text-ink">{title}</h3>
          <p className="text-sm tabular-nums text-ink-muted">{view.counts}</p>
          {view.pace ? <p className="text-sm tabular-nums text-ink-muted">{view.pace}</p> : null}
          {view.note ? (
            <p className="text-sm text-ink-muted" role="status">
              {view.note}
            </p>
          ) : null}
        </div>
        {view.badge ? (
          <Badge dot pulse={view.badge.pulse} size="md" tone={view.badge.tone}>
            {view.badge.label}
          </Badge>
        ) : group.state === "paused" ? (
          <Badge tone="warning">{t("work.group.paused")}</Badge>
        ) : null}
      </div>
      {view.percent !== null ? (
        <div className="pl-11">
          <ProgressBar
            label={formatMessage("work.progress.label", { group: title })}
            tone={moving ? "accent" : view.state === "disk_full" ? "danger" : "neutral"}
            value={view.percent}
          />
        </div>
      ) : null}
      {group.current_item && view.state !== "paused" ? (
        <div className="grid gap-1 pl-11">
          <p className="flex min-w-0 gap-2 text-xs text-ink-subtle">
            <span className="truncate">{formatMessage("work.progress.current", { item: group.current_item })}</span>
            {view.current ? <span className="shrink-0 tabular-nums">{view.current.detail}</span> : null}
          </p>
          {view.current ? (
            <ProgressBar
              className="h-1"
              label={t("work.progress.currentLabel")}
              tone={moving ? "accent" : "neutral"}
              value={view.current.percent}
            />
          ) : null}
        </div>
      ) : null}
    </li>
  );
}

/** "Al día": a pill per idle group. */
export function UpToDateSection({ groups }: { groups: WorkGroupId[] }) {
  if (groups.length === 0) {
    return null;
  }

  return (
    <Card aria-labelledby="work-up-to-date-title" as="section" padding="md">
      <SectionTitle id="work-up-to-date-title">{t("work.section.upToDate")}</SectionTitle>
      <ul className="flex flex-wrap gap-2">
        {groups.map((id) => (
          <li key={id}>
            <Badge icon={<Check aria-hidden="true" />} size="md" tone="success">
              {groupName(id)}
            </Badge>
          </li>
        ))}
      </ul>
    </Card>
  );
}

export type FailureListProps = {
  items: WorkAttentionItem[];
  onRetry: (item: WorkAttentionItem) => void;
  pendingId: string | null;
};

/** Failed files by name with a readable reason and a "Reintentar" button. Job ids never reach the screen. */
export function FailureList({ items, onRetry, pendingId }: FailureListProps) {
  return (
    <ul aria-label={t("work.attention.label")} className="divide-y divide-line">
      {items.map((item) => {
        const name = attentionFileName(item);
        return (
          <li className="flex flex-col gap-3 p-4 sm:flex-row sm:items-center" key={item.job_id}>
            <div className="flex min-w-0 flex-1 items-center gap-3">
              {item.asset_id ? (
                <span aria-hidden="true" className="block size-9 shrink-0">
                  <Thumbnail
                    alt=""
                    src={assetThumbnailUrl({ id: item.asset_id, thumbnail_etag: null, thumbnail_url: null })}
                  >
                    <FileWarning className="size-4" />
                  </Thumbnail>
                </span>
              ) : (
                <span
                  aria-hidden="true"
                  className="grid size-9 shrink-0 place-items-center rounded-md bg-warning-soft text-warning-ink"
                >
                  <FileWarning className="size-[1.125rem]" />
                </span>
              )}
              <div className="min-w-0">
                <p className={cx("truncate font-medium text-ink", !item.file_name && "italic")}>{name}</p>
                <p className="text-sm text-ink-muted">
                  {groupName(item.group)} · {workErrorText(item)}
                </p>
              </div>
            </div>
            {item.can_retry ? (
              <Button
                aria-label={formatMessage("work.attention.retryAria", { name })}
                className="self-start sm:self-center"
                leadingIcon={<RotateCw />}
                loading={pendingId === item.job_id}
                onClick={() => onRetry(item)}
                size="sm"
              >
                {t("common.retry")}
              </Button>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}

export function SectionTitle({ children, id }: { children: string; id: string }) {
  return (
    <h2 className="mb-1.5 text-xs font-medium tracking-wide text-ink-muted uppercase" id={id}>
      {children}
    </h2>
  );
}
