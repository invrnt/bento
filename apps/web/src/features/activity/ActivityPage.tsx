import { Pause, Play } from "lucide-react";
import type { ReactNode } from "react";

import type { Activity } from "../../api/activity";
import { StatusDot } from "../../components/Badge";
import { Button } from "../../components/Button";
import { Card } from "../../components/Card";
import { PageHeader } from "../../components/PageHeader";
import { ErrorState, LoadingState } from "../../components/States";
import type { StatusTone } from "../../components/StatusIndicator";
import { statusToneMap } from "../../components/StatusIndicator";
import { t } from "../../i18n/dictionary";
import { formatMessage, formatNumber } from "../../lib/format";
import { navigateTo } from "../../lib/navigation";
import { actionableAttention, describeActivity } from "./activityModel";
import type { ActivityStore } from "./activityStore";
import { activityStore, useActivity } from "./activityStore";
import { NoticeList } from "./NoticeList";
import { TechnicalDetails } from "./TechnicalDetails";
import type { ActivityPageApi } from "./useActivityActions";
import { defaultActivityPageApi, useActivityActions } from "./useActivityActions";
import { FailureList, InProgressSection, SectionTitle, UpToDateSection } from "./WorkSections";
import type { WorkHeadlineText } from "./workModel";
import { describeWorkHeadline, upToDateGroups, visibleGroups } from "./workModel";
import type { WorkSummaryStore } from "./workStore";
import { useWorkSummary, workSummaryStore } from "./workStore";

export type { ActivityPageApi } from "./useActivityActions";

export type ActivityPageProps = {
  api?: ActivityPageApi;
  /** Attention item to highlight and focus, from `/activity?attention=<id>` (desktop notifications). */
  focusAttentionId?: string | null;
  /** Polling interval for the job list in "Technical details"; `null` loads each page once. */
  jobsPollMs?: number | null;
  onNavigate?: (href: string) => void;
  store?: ActivityStore;
  workStore?: WorkSummaryStore;
};

const headlineTones: Record<WorkHeadlineText["state"], StatusTone> = {
  attention: "warning",
  idle: "success",
  paused: "idle",
  working: "active",
};

/**
 * Actividad: what Bento does in the background, grouped by purpose. A headline with the main task and time left,
 * one global pause, the groups in progress, the idle ones as pills, what needs attention (files by name, never job
 * ids) and, collapsed, the raw job list for support. There is no reindex here: repairs live in Ajustes › Búsqueda.
 */
export function ActivityPage({
  api = defaultActivityPageApi,
  focusAttentionId = null,
  jobsPollMs,
  onNavigate = navigateTo,
  store = activityStore,
  workStore = workSummaryStore,
}: ActivityPageProps) {
  const cloud = useActivity(store);
  const work = useWorkSummary(workStore);
  const { pendingItemId, retryFailure, runAttention, savingPause, togglePaused } = useActivityActions(
    api,
    { refreshActivity: cloud.refresh, refreshWork: work.refresh, replaceWork: work.replace },
    onNavigate,
  );
  const summary = work.summary;
  // Upload failures now arrive per file in the work summary; the rest are cloud and account notices.
  const notices = cloud.activity
    ? actionableAttention(cloud.activity).filter((item) => item.kind !== "upload_failed")
    : [];
  const failures = summary?.attention ?? [];
  const attentionCount = failures.length + notices.length;

  const pauseButton = summary ? (
    <Button
      leadingIcon={summary.paused ? <Play /> : <Pause />}
      loading={savingPause}
      onClick={() => void togglePaused(summary.paused)}
      variant={summary.paused ? "primary" : "secondary"}
    >
      {summary.paused ? t("work.resume") : t("work.pauseAll")}
    </Button>
  ) : null;

  return (
    <div className="grid w-full max-w-4xl content-start gap-4">
      <PageHeader className="mb-2" description={t("activity.subtitle")} title={t("activity.title")} />

      {work.isLoading && !summary ? <LoadingState label={t("activity.loading")} /> : null}
      {!summary && work.error ? <ErrorState body={t("activity.error")} onRetry={() => void work.refresh()} /> : null}

      {summary ? (
        <>
          <Headline action={pauseButton} cloud={cloud.activity} headline={describeWorkHeadline(summary)} />
          <InProgressSection allPaused={summary.paused} groups={visibleGroups(summary)} />
          <UpToDateSection groups={upToDateGroups(summary)} />
        </>
      ) : null}

      {attentionCount > 0 ? (
        <Card aria-labelledby="work-attention-title" as="section" className="overflow-hidden" padding="none">
          <div className="px-5 pt-4">
            <SectionTitle id="work-attention-title">
              {formatMessage("work.section.attention", { count: formatNumber(attentionCount) })}
            </SectionTitle>
          </div>
          {failures.length > 0 ? (
            <FailureList items={failures} onRetry={(item) => void retryFailure(item)} pendingId={pendingItemId} />
          ) : null}
          {notices.length > 0 ? (
            <div className={failures.length > 0 ? "border-t border-line" : undefined}>
              <NoticeList
                focusId={focusAttentionId}
                items={notices}
                onRun={(item) => void runAttention(item)}
                pendingId={pendingItemId}
              />
            </div>
          ) : null}
        </Card>
      ) : null}

      <TechnicalDetails api={api} pollMs={jobsPollMs} summary={summary} />
    </div>
  );
}

function Headline({
  action,
  cloud,
  headline,
}: {
  action: ReactNode;
  cloud: Activity | null;
  headline: WorkHeadlineText;
}) {
  // A removed device or a lost connection stops everything, so it takes the headline.
  const blocking = cloud ? describeActivity(cloud) : null;
  const override = blocking && (blocking.kind === "removed" || blocking.kind === "offline") ? blocking : null;
  const title = override?.label ?? headline.title;
  const detail = override?.detail ?? headline.detail;
  const tone = override?.tone ?? headlineTones[headline.state];

  return (
    <Card
      aria-labelledby="activity-status-title"
      as="section"
      className="flex flex-col gap-4 sm:flex-row sm:items-center"
      padding="md"
    >
      <div className="flex min-w-0 flex-1 items-center gap-3.5">
        <StatusDot className="size-2.5" pulse={tone === "active"} tone={statusToneMap[tone]} />
        <div className="min-w-0">
          <h2 className="text-md font-semibold text-ink" id="activity-status-title">
            {title}
          </h2>
          <p className="text-sm text-ink-muted">{detail}</p>
        </div>
      </div>
      {action ? <div className="shrink-0 self-start sm:self-center">{action}</div> : null}
    </Card>
  );
}
