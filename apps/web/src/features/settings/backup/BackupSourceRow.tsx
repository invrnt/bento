import { RefreshCw, Trash2 } from "lucide-react";
import type { ReactNode } from "react";
import type { BackupSource } from "../../../api/backup";
import type { BadgeTone } from "../../../components/Badge";
import { Badge } from "../../../components/Badge";
import { CheckboxBox } from "../../../components/Checkbox";
import { IconButton } from "../../../components/IconButton";
import { ProgressBar } from "../../../components/ProgressBar";
import { t } from "../../../i18n/dictionary";
import { formatPlural } from "../../../lib/format";
import { backupKindIcon } from "../../onboarding/backupSources";
import { formatBytes, formatCount, tf } from "../../onboarding/format";
import { sourceProgress } from "./backupModel";

const stateTones: Record<BackupSource["state"], BadgeTone> = {
  error: "danger",
  idle: "success",
  paused: "neutral",
  scanning: "warning",
  uploading: "accent",
};

export function BackupSourceRow({
  destination,
  onRemove,
  onScan,
  onToggle,
  source,
}: {
  /** Where the folder is saved, under its path. */
  destination?: ReactNode;
  onRemove: () => void;
  onScan: () => void;
  onToggle: (enabled: boolean) => void;
  source: BackupSource;
}) {
  const Icon = backupKindIcon(null);
  const active = source.state === "uploading" || source.state === "scanning";
  const progress = sourceProgress(source);

  return (
    <div className="flex flex-col gap-3 px-5 py-4 sm:flex-row sm:items-center">
      <div className="flex min-w-0 flex-1 items-start gap-3">
        <CheckboxBox
          aria-label={tf("backup.source.toggle", { name: source.label })}
          boxClassName="mt-2.5"
          checked={source.enabled}
          onChange={(event) => onToggle(event.target.checked)}
        />
        <span
          aria-hidden="true"
          className="grid size-9 shrink-0 place-items-center rounded-md bg-sunken text-ink-muted"
        >
          <Icon className="size-[1.125rem]" strokeWidth={1.75} />
        </span>
        <div className="grid min-w-0 flex-1 gap-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="truncate text-base font-medium text-ink">{source.label}</span>
            <Badge dot pulse={active} tone={source.enabled ? stateTones[source.state] : "neutral"}>
              {source.enabled ? sourceStateLabel(source) : t("backup.source.disabled")}
            </Badge>
            {source.one_shot ? <Badge tone="neutral">{t("backup.source.oneShot")}</Badge> : null}
          </div>
          <span className="truncate font-mono text-xs text-ink-muted">{source.path}</span>
          {destination}
          {active && source.files_total > 0 ? (
            <div className="mt-1 grid max-w-sm gap-1">
              <ProgressBar label={tf("backup.source.progressLabel", { name: source.label })} value={progress} />
              <span className="text-xs tabular-nums text-ink-muted">
                {formatPlural(
                  source.files_total,
                  { one: "backup.source.progress.one", other: "backup.source.progress.other" },
                  {
                    done: formatCount(source.files_done),
                    pending: formatBytes(source.bytes_pending),
                    total: formatCount(source.files_total),
                  },
                )}
              </span>
            </div>
          ) : null}
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-1 self-end sm:self-center">
        <IconButton
          disabled={!source.enabled}
          icon={<RefreshCw />}
          label={tf("backup.source.scan", { name: source.label })}
          onClick={onScan}
          tooltipAlign="end"
        />
        <IconButton
          icon={<Trash2 />}
          label={tf("backup.source.remove", { name: source.label })}
          onClick={onRemove}
          tooltipAlign="end"
        />
      </div>
    </div>
  );
}

function sourceStateLabel(source: BackupSource): string {
  switch (source.state) {
    case "uploading":
      return formatPlural(
        source.files_pending,
        { one: "backup.state.uploading.one", other: "backup.state.uploading.other" },
        { count: formatCount(source.files_pending) },
      );
    case "scanning":
      return t("backup.state.scanning");
    case "paused":
      return t("backup.state.paused");
    case "error":
      return t("backup.state.error");
    default:
      return t("backup.state.idle");
  }
}
