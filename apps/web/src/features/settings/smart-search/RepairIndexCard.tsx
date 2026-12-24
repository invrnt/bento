import { Square, Terminal, Wrench } from "lucide-react";
import { useMemo } from "react";
import type { ApiClient } from "../../../api/client";
import { Badge } from "../../../components/Badge";
import { Button } from "../../../components/Button";
import { ProgressBar } from "../../../components/ProgressBar";
import { t } from "../../../i18n/dictionary";
import { formatDuration, formatMessage, formatNumber, formatPlural } from "../../../lib/format";
import { groupPercent } from "../../activity/workModel";
import type { WorkSummaryStore } from "../../activity/workStore";
import { SettingsCard } from "../SettingsCard";
import type { RepairIndexApi } from "./useRepairIndex";
import { createRepairIndexApi, useRepairIndex } from "./useRepairIndex";

export type RepairIndexCardProps = {
  /** Repair calls; built from `client` by default. */
  api?: RepairIndexApi;
  client?: ApiClient;
  /** Work summary for the repair's progress; the shared store by default. */
  store?: WorkSummaryStore;
};

/**
 * Ajustes › Búsqueda › "Reparar el índice de búsqueda". The app only fills in what is missing; redoing everything
 * from scratch is a CLI command, so there is no button for it anywhere in the UI.
 */
export function RepairIndexCard({ api, client, store }: RepairIndexCardProps) {
  const repairApi = useMemo(() => api ?? createRepairIndexApi(client), [api, client]);
  const { cancel, cancelling, estimate, estimateError, repair, start, starting } = useRepairIndex(repairApi, store);
  const files = estimate?.files ?? null;

  return (
    <SettingsCard
      description={t("smartSearch.repair.body")}
      footer={
        <p className="flex items-start gap-2 text-sm text-ink-muted">
          <Terminal aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
          <span>
            {t("smartSearch.repair.cliNote")} <code className="font-mono text-ink">bento index repair --all</code>
          </span>
        </p>
      }
      icon={<Wrench />}
      title={t("smartSearch.repair.title")}
    >
      <div className="grid gap-3 px-5 py-4">
        <div className="flex flex-col gap-3 sm:flex-row sm:items-center">
          <div className="min-w-0 flex-1">
            <p className="flex flex-wrap items-center gap-2 font-medium text-ink">
              {t("smartSearch.repair.missing.title")}
              <Badge tone="accent">{t("smartSearch.repair.recommended")}</Badge>
            </p>
            <p className="text-sm text-ink-muted">
              {t("smartSearch.repair.missing.body")}{" "}
              {files !== null ? describeEstimate(files, estimate?.estimated_seconds ?? null) : null}
              {files === null && estimateError ? t("smartSearch.repair.estimateError") : null}
            </p>
          </div>
          {repair ? (
            <Button
              className="self-start sm:self-center"
              leadingIcon={<Square />}
              loading={cancelling}
              onClick={() => void cancel()}
              variant="danger-ghost"
            >
              {t("smartSearch.repair.cancel")}
            </Button>
          ) : (
            <Button
              className="self-start sm:self-center"
              disabled={files === 0}
              loading={starting}
              onClick={() => void start()}
              variant="primary"
            >
              {t("smartSearch.repair.start")}
            </Button>
          )}
        </div>

        {repair ? (
          <div aria-live="polite" className="grid gap-1.5" role="status">
            <p className="text-sm text-ink">
              {t(repair.scope === "all" ? "smartSearch.repair.runningAll" : "smartSearch.repair.running")}
              {repair.total > 0
                ? ` · ${formatPlural(
                    repair.total,
                    { one: "smartSearch.repair.progress.one", other: "smartSearch.repair.progress.other" },
                    { done: formatNumber(repair.done), total: formatNumber(repair.total) },
                  )}`
                : ` · ${t(repair.state === "queued" ? "smartSearch.repair.queued" : "work.progress.preparing")}`}
            </p>
            {repair.total > 0 ? (
              <ProgressBar label={t("smartSearch.repair.progressLabel")} value={groupPercent(repair) ?? 0} />
            ) : null}
          </div>
        ) : null}
      </div>
    </SettingsCard>
  );
}

/** `Ahora: 12 archivos · ~3 min.`, `Ahora: 0 archivos · instantáneo.` */
function describeEstimate(files: number, seconds: number | null): string {
  const count = formatPlural(files, { one: "smartSearch.repair.files.one", other: "smartSearch.repair.files.other" });
  const time =
    files === 0 || seconds === 0
      ? t("smartSearch.repair.instant")
      : seconds !== null
        ? formatMessage("smartSearch.repair.duration", { duration: formatDuration(seconds) ?? "" })
        : null;
  return formatMessage("smartSearch.repair.now", { summary: time ? `${count} · ${time}` : count });
}
