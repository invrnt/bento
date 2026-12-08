import type { LucideIcon } from "lucide-react";
import { Cloud, HardDrive, LoaderCircle, TriangleAlert } from "lucide-react";

import type { DriveAsset } from "../../../api/drive";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";

/** Where a file's copy is: in Telegram, uploading, only here, failed. */
export type SyncStateBadgeProps = {
  asset: DriveAsset | undefined;
  className?: string;
  /** Icon only (table column) or icon + text (details pane). */
  variant: "icon" | "label";
};

export type SyncState = "failed" | "local" | "remote" | "uploading";

// Backend values (`PhotoItemDetails.remote_state`): `remote | uploading | failed | local_only`. The rest are the
// documented client aliases (`uploaded`, `pending`, ...) and the upload job statuses, accepted defensively.
const remoteStates: Record<string, SyncState> = {
  failed: "failed",
  local_only: "local",
  pending: "uploading",
  queued: "uploading",
  remote: "remote",
  retrying: "uploading",
  running: "uploading",
  synced: "remote",
  uploaded: "remote",
  uploading: "uploading",
};

/**
 * The sync state of an asset, or null when unknown. A null `remote_state` means the listing did not compute it (not
 * "never uploaded"), so it shows nothing rather than guessing "only on this device".
 */
export function syncStateOf(asset: DriveAsset | undefined): SyncState | null {
  const remote = asset?.remote_state;
  if (!remote) {
    return null;
  }
  return remoteStates[remote] ?? null;
}

const stateStyles: Record<SyncState, { icon: LucideIcon; label: MessageKey; tone: string }> = {
  failed: { icon: TriangleAlert, label: "drive.table.sync.failed", tone: "text-danger-ink" },
  local: { icon: HardDrive, label: "drive.table.sync.local", tone: "text-ink-muted" },
  remote: { icon: Cloud, label: "drive.table.sync.remote", tone: "text-ink-subtle" },
  uploading: { icon: LoaderCircle, label: "drive.table.sync.uploading", tone: "text-warning-ink" },
};

export function SyncStateBadge({ asset, className, variant }: SyncStateBadgeProps) {
  const state = syncStateOf(asset);
  if (!state) {
    return null;
  }

  const style = stateStyles[state];
  const Icon = style.icon;
  const label = t(style.label);
  const icon = (
    <Icon
      aria-hidden="true"
      className={cx("size-3.5 shrink-0", state === "uploading" && "animate-spin motion-reduce:animate-none")}
      strokeWidth={2}
    />
  );

  if (variant === "icon") {
    return (
      <span
        aria-label={label}
        className={cx("inline-flex items-center justify-center", style.tone, className)}
        data-sync-state={state}
        role="img"
        title={label}
      >
        {icon}
      </span>
    );
  }

  return (
    <span
      className={cx("inline-flex min-w-0 items-center gap-1.5 text-sm", style.tone, className)}
      data-sync-state={state}
    >
      {icon}
      <span className="truncate">{label}</span>
    </span>
  );
}
