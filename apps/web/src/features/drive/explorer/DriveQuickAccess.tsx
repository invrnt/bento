import { ChevronDown, ChevronRight, FolderOpen, Pencil, PinOff, Upload } from "lucide-react";
import { useId } from "react";

import type { DriveAsset, DrivePinnedFolder } from "../../../api/drive";
import { ActionContextMenu } from "../../../components/ActionContextMenu";
import { Button } from "../../../components/Button";
import { IconButton } from "../../../components/IconButton";
import { t } from "../../../i18n/dictionary";
import { appLocale, formatMessage, formatPlural } from "../../../lib/format";
import { FileTypeIcon } from "../FileTypeIcon";
import type { QuickAccessState } from "./useQuickAccess";

const MAX_RECENT = 4;

export type DriveQuickAccessProps = {
  collapsed: boolean;
  /** Reference time for "hoy" / "ayer"; defaults to the current time. */
  now?: Date;
  onCollapsedChange: (collapsed: boolean) => void;
  onNavigate: (folderId: string) => void;
  onOpenAsset: (asset: DriveAsset) => void;
  onUnpin: (folderId: string) => void;
  quickAccess: QuickAccessState;
  thumbnailUrl: (asset: DriveAsset) => string | null;
};

/**
 * Root view header: recent files with why they are there, and pinned folders.
 * Contract: docs/design/drive-explorer.md.
 */
export function DriveQuickAccess({
  collapsed,
  now,
  onCollapsedChange,
  onNavigate,
  onOpenAsset,
  onUnpin,
  quickAccess,
  thumbnailUrl,
}: DriveQuickAccessProps) {
  const baseId = useId();
  const data = quickAccess.data;
  if (!data || (data.recent.length === 0 && data.pinned.length === 0)) {
    return null;
  }

  const titleId = `${baseId}-title`;
  const bodyId = `${baseId}-body`;
  const pinnedTitleId = `${baseId}-pinned`;
  const recent = data.recent.slice(0, MAX_RECENT);
  const reference = now ?? new Date();

  return (
    <section aria-labelledby={titleId} className="flex flex-col gap-3">
      <div className="flex min-w-0 items-center gap-3">
        <div className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-3 gap-y-0.5">
          <h2 className="text-base font-semibold text-ink" id={titleId}>
            {t("drive.quick.title")}
          </h2>
          <p className="truncate text-sm text-ink-muted">{t("drive.quick.subtitle")}</p>
        </div>
        <Button
          aria-controls={collapsed ? undefined : bodyId}
          aria-expanded={!collapsed}
          onClick={() => onCollapsedChange(!collapsed)}
          size="sm"
          trailingIcon={collapsed ? <ChevronRight aria-hidden="true" /> : <ChevronDown aria-hidden="true" />}
          variant="ghost"
        >
          {collapsed ? t("drive.quick.show") : t("drive.quick.hide")}
        </Button>
      </div>

      {collapsed ? null : (
        <div className="flex flex-col gap-4" id={bodyId}>
          {recent.length > 0 ? (
            <ul
              aria-label={t("drive.quick.recent.label")}
              className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4"
            >
              {recent.map((asset) => (
                <li className="min-w-0" key={asset.id}>
                  <RecentCard
                    asset={asset}
                    now={reference}
                    onOpen={onOpenAsset}
                    reasonId={`${baseId}-reason-${asset.id}`}
                    thumbnail={thumbnailUrl(asset)}
                  />
                </li>
              ))}
            </ul>
          ) : null}

          {data.pinned.length > 0 ? (
            <section aria-labelledby={pinnedTitleId} className="flex flex-col gap-2">
              <h3 className="text-sm font-medium text-ink-muted" id={pinnedTitleId}>
                {t("drive.quick.pinned.title")}
              </h3>
              <ul aria-labelledby={pinnedTitleId} className="grid grid-cols-2 gap-2 lg:grid-cols-4">
                {data.pinned.map((pinned) => (
                  <li className="min-w-0" key={pinned.folder.id}>
                    <PinnedCard onNavigate={onNavigate} onUnpin={onUnpin} pinned={pinned} />
                  </li>
                ))}
              </ul>
            </section>
          ) : (
            <p className="truncate text-sm text-ink-muted">{t("drive.quick.pinned.empty")}</p>
          )}
        </div>
      )}
    </section>
  );
}

const cardClass =
  "focus-ring flex w-full min-w-0 items-center gap-3 rounded-lg border border-line bg-raised p-2 text-left " +
  "transition-[background-color,border-color] duration-150 hover:border-line-strong hover:bg-hover";

/** Overrides FileTypeIcon's list size so a preview or kind tile fills the 48px slot. */
const thumbClass =
  "grid size-12 shrink-0 place-items-center overflow-hidden rounded-md bg-subtle " +
  "[&>span]:size-full [&>span]:rounded-md [&_svg]:size-6";

function RecentCard({
  asset,
  now,
  onOpen,
  reasonId,
  thumbnail,
}: {
  asset: DriveAsset;
  now: Date;
  onOpen: (asset: DriveAsset) => void;
  reasonId: string;
  thumbnail: string | null;
}) {
  const reason = recentReason(asset, now);
  const ReasonIcon = reason.uploaded ? Upload : Pencil;
  return (
    <button
      aria-describedby={reasonId}
      aria-label={formatMessage("drive.quick.recent.open", { name: asset.filename })}
      className={cardClass}
      onClick={() => onOpen(asset)}
      title={asset.filename}
      type="button"
    >
      <span className={thumbClass}>
        <FileTypeIcon
          mimeType={asset.mime_type}
          name={asset.filename}
          previewSrc={thumbnail}
          size="list"
          type="asset"
        />
      </span>
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="truncate text-sm font-medium text-ink">{asset.filename}</span>
        <span className="flex min-w-0 items-center gap-1 text-xs text-ink-muted" id={reasonId}>
          <ReasonIcon aria-hidden="true" className="size-3 shrink-0" />
          <span className="truncate">{reason.text}</span>
        </span>
      </span>
    </button>
  );
}

function PinnedCard({
  onNavigate,
  onUnpin,
  pinned,
}: {
  onNavigate: (folderId: string) => void;
  onUnpin: (folderId: string) => void;
  pinned: DrivePinnedFolder;
}) {
  const { folder, item_count: itemCount } = pinned;
  const count = formatPlural(itemCount, {
    one: "drive.quick.pinned.count.one",
    other: "drive.quick.pinned.count.other",
  });
  return (
    <ActionContextMenu
      items={[
        {
          icon: <FolderOpen aria-hidden="true" />,
          id: "open",
          label: t("drive.quick.pinned.open"),
          onSelect: () => onNavigate(folder.id),
        },
        {
          icon: <PinOff aria-hidden="true" />,
          id: "unpin",
          label: t("drive.quick.pinned.unpin"),
          onSelect: () => onUnpin(folder.id),
        },
      ]}
      label={formatMessage("drive.quick.pinned.menu", { name: folder.name })}
    >
      <div className="group relative min-w-0" data-pinned-folder={folder.id}>
        <button
          className={`${cardClass} pr-10`}
          onClick={() => onNavigate(folder.id)}
          title={folder.name}
          type="button"
        >
          <FileTypeIcon name={folder.name} size="list" type="folder" />
          <span className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="truncate text-sm font-medium text-ink">{folder.name}</span>
            <span className="truncate text-xs text-ink-muted">{count}</span>
          </span>
        </button>
        <span className="absolute top-1/2 right-1.5 -translate-y-1/2">
          <IconButton
            className="opacity-70 group-hover:opacity-100 focus-visible:opacity-100"
            icon={<PinOff />}
            label={t("drive.quick.pinned.unpin")}
            onClick={() => onUnpin(folder.id)}
            size="sm"
          />
        </span>
      </div>
    </ActionContextMenu>
  );
}

/** "Subido" when the file was not changed after it arrived (same minute), else "Modificado"; with a relative day. */
function recentReason(asset: DriveAsset, now: Date): { text: string; uploaded: boolean } {
  const created = new Date(asset.created_at);
  const updated = new Date(asset.updated_at);
  const uploaded =
    Number.isNaN(updated.getTime()) ||
    (!Number.isNaN(created.getTime()) && Math.abs(updated.getTime() - created.getTime()) < 60_000);
  const when = relativeWhen(Number.isNaN(updated.getTime()) ? created : updated, now);
  const key = uploaded ? "drive.quick.reason.uploaded" : "drive.quick.reason.modified";
  return { text: formatMessage(key, { when }), uploaded };
}

function relativeWhen(date: Date, now: Date): string {
  if (Number.isNaN(date.getTime())) {
    return "—";
  }
  const locale = appLocale();
  const time = new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit" }).format(date);
  const days = dayNumber(now) - dayNumber(date);
  if (days === 0) {
    return formatMessage("drive.quick.when.today", { time });
  }
  if (days === 1) {
    return formatMessage("drive.quick.when.yesterday", { time });
  }
  const formatted = new Intl.DateTimeFormat(locale, {
    day: "numeric",
    month: "short",
    ...(date.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  }).format(date);
  return formatMessage("drive.quick.when.date", { date: formatted });
}

/** Local calendar day as a whole number, so DST shifts do not break "ayer". */
function dayNumber(date: Date): number {
  return Math.round(Date.UTC(date.getFullYear(), date.getMonth(), date.getDate()) / 86_400_000);
}
