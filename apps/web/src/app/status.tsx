import { HardDrive } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { AccountStatus, TelegramAccount } from "../api/account";
import { accountAvatarPath, getAccount } from "../api/account";
import { absoluteApiPath } from "../api/client";
import type { VaultStatus } from "../api/vault";
import { getVault } from "../api/vault";
import { StatusDot } from "../components/Badge";
import { StatusIndicator, statusToneMap } from "../components/StatusIndicator";
import type { ActivityStatus } from "../features/activity/activityModel";
import { appRoutes, describeActivity } from "../features/activity/activityModel";
import type { ActivityStore } from "../features/activity/activityStore";
import { activityStore, useActivity } from "../features/activity/activityStore";
import { describeWorkStatus } from "../features/activity/workModel";
import type { WorkSummaryStore } from "../features/activity/workStore";
import { useWorkSummary, workSummaryStore } from "../features/activity/workStore";
import { BackupSidebarCard } from "../features/backup/BackupSidebarCard";
import { needsBackup, openBackupDialog, useBackupDialog } from "../features/backup/backupNudge";
import { t } from "../i18n/dictionary";
import { cx } from "../lib/cx";
import { formatBytes, formatMessage } from "../lib/format";
import { spaceHref } from "../lib/spacePath";
import { usePolledResource } from "../lib/usePolledResource";

type NavigateProps = {
  onNavigate?: (href: string) => void;
};

/* ------------------------------------------------------------------------------------------------
 * Top-bar pill
 * --------------------------------------------------------------------------------------------- */

export type ActivityStatusPillProps = NavigateProps & {
  status: ActivityStatus;
};

/** The always-visible pill in the top bar. One polite live region for the whole shell. */
export function ActivityStatusPill({ onNavigate, status }: ActivityStatusPillProps) {
  return (
    <div aria-live="polite" role="status">
      <StatusIndicator
        detail={status.detail}
        href={appRoutes.activity}
        label={status.label}
        onNavigate={onNavigate}
        tone={status.tone}
      />
    </div>
  );
}

/** Driven by the work summary's headline (`describeWorkStatus`); a removed device or no connection outranks it. */
export function ConnectedActivityStatusPill({
  onNavigate,
  store = activityStore,
  workStore = workSummaryStore,
}: NavigateProps & { store?: ActivityStore; workStore?: WorkSummaryStore }) {
  const { activity, error } = useActivity(store);
  const work = useWorkSummary(workStore);
  const status = describeWorkStatus(work.summary, activity, work.error, error);
  return <ActivityStatusPill onNavigate={onNavigate} status={status} />;
}

/**
 * @deprecated Kept so `App.tsx` keeps compiling unchanged; it now shows the `/activity` summary.
 * Switch the import to `ConnectedActivityStatusPill`.
 */
export const ConnectedGlobalJobStatusIndicator = ConnectedActivityStatusPill;

/* ------------------------------------------------------------------------------------------------
 * Sidebar footer
 * --------------------------------------------------------------------------------------------- */

export type SidebarUsage = { bytes: number; scope: "cloud" | "device" };

export type SidebarStatusProps = NavigateProps & {
  account: TelegramAccount | null;
  avatarUrl?: string | null;
  status: ActivityStatus;
  usage: SidebarUsage | null;
};

/** Avatar, usage and one status line. The whole block opens Activity. */
export function SidebarStatus({ account, avatarUrl, onNavigate, status, usage }: SidebarStatusProps) {
  const name = account?.display_name || t("statusFooter.thisDevice");
  const usageText = usage
    ? formatMessage(usage.scope === "cloud" ? "statusFooter.usageCloud" : "statusFooter.usageDevice", {
        size: formatBytes(usage.bytes),
      })
    : null;

  return (
    <a
      aria-label={[name, usageText, status.label, t("statusFooter.open")].filter(Boolean).join(". ")}
      className="focus-ring group/status -mx-1 flex items-center gap-3 rounded-lg p-2 transition-colors duration-150 hover:bg-hover"
      href={appRoutes.activity}
      onClick={(event) => {
        if (!onNavigate) {
          return;
        }
        event.preventDefault();
        onNavigate(appRoutes.activity);
      }}
    >
      <Avatar account={account} src={avatarUrl ?? null} />
      <span className="grid min-w-0 flex-1 leading-tight">
        <span className="truncate text-sm font-medium text-ink">{name}</span>
        {usageText ? <span className="mt-0.5 truncate text-xs tabular-nums text-ink-muted">{usageText}</span> : null}
        <span className="mt-1.5 flex min-w-0 items-center gap-1.5 text-xs text-ink-muted group-hover/status:text-ink">
          <StatusDot pulse={status.tone === "active"} tone={statusToneMap[status.tone]} />
          <span className="truncate">{status.label}</span>
        </span>
      </span>
    </a>
  );
}

function Avatar({ account, src }: { account: TelegramAccount | null; src: string | null }) {
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const base = "grid size-9 shrink-0 place-items-center overflow-hidden rounded-full ring-1 ring-line";

  if (!account) {
    return (
      <span aria-hidden="true" className={cx(base, "bg-sunken text-ink-subtle")}>
        <HardDrive className="size-4" strokeWidth={1.75} />
      </span>
    );
  }

  if (src && src !== failedSrc) {
    return (
      <span aria-hidden="true" className={cx(base, "bg-sunken")}>
        <img alt="" className="size-full object-cover" draggable={false} onError={() => setFailedSrc(src)} src={src} />
      </span>
    );
  }

  return (
    <span aria-hidden="true" className={cx(base, "bg-accent-soft text-sm font-semibold text-accent-ink")}>
      {initials(account.display_name)}
    </span>
  );
}

function initials(name: string): string {
  const letters = name
    .trim()
    .split(/\s+/)
    .slice(0, 2)
    .map((part) => Array.from(part)[0] ?? "")
    .join("");
  return letters.toLocaleUpperCase() || "·";
}

export type SidebarStatusApi = {
  getAccount: () => Promise<AccountStatus>;
  getVault: () => Promise<VaultStatus>;
};

/** Vault states whose library is kept in the Telegram cloud. */
const cloudVaultStates: ReadonlySet<VaultStatus["state"]> = new Set(["ready", "bootstrapping"]);

const defaultSidebarApi: SidebarStatusApi = { getAccount: () => getAccount(), getVault: () => getVault() };

export function ConnectedSidebarStatus({
  api = defaultSidebarApi,
  onNavigate,
  store = activityStore,
}: NavigateProps & { api?: SidebarStatusApi; store?: ActivityStore }) {
  const { activity, error } = useActivity(store);
  const { revision } = useBackupDialog();
  const account = usePolledResource(api.getAccount, 300_000, revision);
  const vault = usePolledResource(api.getVault, 60_000, revision);
  const signedIn = account.data?.step === "authorized" ? account.data.account : null;
  // A locked vault (e.g. this device was removed) reports no usage: say nothing rather than "0 B".
  // The figure is the size of the library (the catalog), never the disk space Bento takes on this computer.
  // Whether it lives in the cloud comes from the vault, so a slow or failed account poll does not relabel it.
  const usage: SidebarUsage | null =
    vault.data && vault.data.state !== "locked"
      ? { bytes: vault.data.usage.bytes, scope: cloudVaultStates.has(vault.data.state) ? "cloud" : "device" }
      : null;

  return (
    <>
      {needsBackup(vault.data) ? (
        <BackupSidebarCard files={vault.data?.usage?.files ?? 0} onActivate={openBackupDialog} />
      ) : null}
      <SidebarStatus
        account={signedIn}
        avatarUrl={signedIn ? absoluteApiPath(accountAvatarPath) : null}
        onNavigate={onNavigate}
        status={describeActivity(activity, error)}
        usage={usage}
      />
    </>
  );
}

/* ------------------------------------------------------------------------------------------------
 * Desktop notifications → in-app routes
 * --------------------------------------------------------------------------------------------- */

const desktopTargets: Record<string, string> = {
  activity: appRoutes.activity,
  devices: appRoutes.devices,
  drive: "/drive",
  "recovery-kit": appRoutes.recoveryKit,
  settings: appRoutes.settings,
};

/** Pages of one shared space; the request names it in `spaceId`. */
const spaceTargets: Record<string, string> = {
  "space-drive": "/drive",
  "space-people": "/people",
  "space-photos": "/photos",
  "space-trash": "/trash",
};

/** Settings notifications that have a better home than the General section. */
const settingsAttentionTargets: Record<string, string> = {
  device_removed: appRoutes.account,
};

/**
 * Maps a desktop `NavigateRequest` (`{target, spaceId?, attentionId?}`) to a route. Unknown targets from a
 * newer desktop build fall back to Activity; anything that is not a request is ignored.
 */
export function desktopNavigationHref(request: unknown): string | null {
  if (!isRecord(request) || typeof request.target !== "string") {
    return null;
  }

  if (Object.hasOwn(spaceTargets, request.target) && typeof request.spaceId === "string" && request.spaceId) {
    return spaceHref(spaceTargets[request.target], request.spaceId);
  }

  const href = Object.hasOwn(desktopTargets, request.target) ? desktopTargets[request.target] : appRoutes.activity;
  const attentionId = request.attentionId;
  if (typeof attentionId !== "string" || attentionId.length === 0 || attentionId.length > 200) {
    return href;
  }
  if (href === appRoutes.activity) {
    return `${appRoutes.activity}?attention=${encodeURIComponent(attentionId)}`;
  }
  if (href === appRoutes.settings && Object.hasOwn(settingsAttentionTargets, attentionId)) {
    return settingsAttentionTargets[attentionId];
  }

  return href;
}

type NavigateBridge = { onNavigate?: (listener: (request: unknown) => void) => unknown };

/**
 * Subscribes to `window.bento.onNavigate` when the desktop bridge offers it. In a plain browser,
 * or with an older desktop build, this is a no-op.
 */
export function subscribeDesktopNavigation(
  listener: (href: string) => void,
  bridge: unknown = typeof window !== "undefined" ? window.bento : undefined,
): () => void {
  const candidate = isRecord(bridge) ? (bridge as NavigateBridge).onNavigate : undefined;
  if (typeof candidate !== "function") {
    return () => undefined;
  }

  const unsubscribe = candidate.call(bridge, (request) => {
    const href = desktopNavigationHref(request);
    if (href) {
      listener(href);
    }
  });

  return typeof unsubscribe === "function" ? (unsubscribe as () => void) : () => undefined;
}

/** Routes the renderer when the user clicks a desktop notification. Call once from `App`. */
export function useDesktopNavigation(navigate: (href: string) => void): void {
  const navigateRef = useRef(navigate);
  navigateRef.current = navigate;

  useEffect(() => subscribeDesktopNavigation((href) => navigateRef.current(href)), []);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}
