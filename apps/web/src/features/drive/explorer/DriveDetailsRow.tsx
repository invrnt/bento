import { Download, Scissors, Send } from "lucide-react";

import { ActionContextMenu } from "../../../components/ActionContextMenu";
import { IconButton } from "../../../components/IconButton";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatDate, formatMessage, formatPlural } from "../../../lib/format";
import type { EntryCardProps } from "../DriveEntryCards";
import { DriveEntryMenu, EntrySelectionCheckbox, EntryStateBadge, entryKeyHandlers } from "../DriveEntryCards";
import { entryKindLabel } from "../driveBrowserModel";
import type { DriveEntry } from "../driveModel";
import { formatBytes } from "../driveModel";
import { FileTypeIcon } from "../FileTypeIcon";
import { useEntryDragAndDrop } from "../useEntryDragAndDrop";
import { detailsColumns } from "./DriveDetailsHeader";
import { InlineRename } from "./InlineRename";
import { SyncStateBadge } from "./SyncStateBadge";
import type { DriveDensity } from "./types";
import { listRowHeightFor } from "./types";

export type DriveDetailsRowProps = EntryCardProps & {
  density: DriveDensity;
  onRenameCancel: () => void;
  onRenameSubmit: (name: string) => void;
  renaming: boolean;
};

/** Files: their size. Folders: "8 elementos" from the listing's live child count, or — when unknown. */
export function entrySizeLabel(entry: DriveEntry): string {
  if (entry.kind === "folder") {
    return typeof entry.itemCount === "number"
      ? formatPlural(entry.itemCount, { one: "drive.table.items.one", other: "drive.table.items.other" })
      : "—";
  }
  return formatBytes(entry.sizeBytes) || "—";
}

const revealOnRow =
  "opacity-0 transition-opacity duration-150 focus-within:opacity-100 group-hover/row:opacity-100 group-focus-within/row:opacity-100 [@media(hover:none)]:opacity-100";

export function DriveDetailsRow({
  cut,
  density,
  entry,
  handlers,
  index,
  onRenameCancel,
  onRenameSubmit,
  onToggleSelection,
  renaming,
  searchMode,
  selected,
  selectionMode,
}: DriveDetailsRowProps) {
  const dnd = useEntryDragAndDrop(entry, handlers);
  const compact = density === "compact";
  const isFile = entry.kind === "asset";
  const subtitle = searchMode && entry.reason && !compact ? entry.reason : null;
  const icon = (
    <FileTypeIcon
      className={compact ? "size-7!" : undefined}
      mimeType={entry.mimeType}
      name={entry.name}
      previewSrc={entry.thumbnailUrl}
      size="list"
      type={entry.kind}
    />
  );
  const cutMarker = cut ? (
    <span className="inline-flex shrink-0 text-ink-subtle" title={t("drive.table.cut")}>
      <Scissors aria-hidden="true" className="size-3.5" />
      <span className="sr-only">{t("drive.table.cut")}</span>
    </span>
  ) : null;

  return (
    <ActionContextMenu
      disabled={renaming}
      heading={handlers.contextHeading(entry)}
      items={() => handlers.contextItems(entry)}
      label={`${t("drive.action.menu")} ${entry.name}`}
      onOpenChange={(open) => {
        if (open) {
          handlers.onContextOpen(entry);
        }
      }}
    >
      <article
        {...dnd.props}
        className={cx(
          "group/row grid h-full items-center gap-3 border-b border-line px-3 transition-[background-color,opacity] duration-150",
          detailsColumns,
          cut && "opacity-50",
          dnd.over ? "bg-accent-soft ring-2 ring-inset ring-accent" : selected ? "bg-accent-soft" : "hover:bg-hover",
        )}
        data-cut={cut ? "" : undefined}
        data-selected={selected ? "" : undefined}
        draggable={!renaming}
        style={{ height: listRowHeightFor(density) }}
      >
        <EntrySelectionCheckbox
          className={selected || selectionMode ? undefined : revealOnRow}
          entry={entry}
          index={index}
          onToggle={onToggleSelection}
          selected={selected}
        />
        {renaming ? (
          <div className="flex min-w-0 items-center gap-3">
            {icon}
            <InlineRename
              className="min-w-0 flex-1"
              kind={entry.kind}
              label={formatMessage("drive.table.rename", { name: entry.name })}
              onCancel={onRenameCancel}
              onSubmit={onRenameSubmit}
              value={entry.name}
            />
          </div>
        ) : (
          <button
            aria-label={`${t("drive.action.open")} ${entry.name}`}
            className="focus-ring flex h-full min-w-0 items-center gap-3 rounded-sm text-left"
            data-entry-index={index}
            onClick={(event) => handlers.activate(entry, index, event)}
            type="button"
            {...entryKeyHandlers(entry, handlers)}
          >
            {icon}
            <span className="grid min-w-0 gap-0.5">
              <span className="flex min-w-0 items-center gap-1.5">
                <span className={cx("truncate font-medium text-ink", compact ? "text-sm" : "text-base")}>
                  {entry.name}
                </span>
                {cutMarker}
                {compact ? <EntryStateBadge className="shrink-0" entry={entry} /> : null}
              </span>
              {compact ? null : (
                <span className="flex min-w-0 items-center gap-2 text-xs text-ink-subtle">
                  {subtitle ? <span className="truncate">{subtitle}</span> : null}
                  <EntryStateBadge entry={entry} />
                </span>
              )}
            </span>
          </button>
        )}
        <span className="hidden truncate text-sm text-ink-muted sm:block">{formatDate(entry.updatedAt)}</span>
        <span className="hidden truncate text-sm text-ink-muted lg:block">{entryKindLabel(entry)}</span>
        <span className="hidden truncate text-right text-sm tabular-nums text-ink-muted sm:block">
          {entrySizeLabel(entry)}
        </span>
        <span className="flex justify-center">
          {isFile ? <SyncStateBadge asset={entry.asset} variant="icon" /> : null}
        </span>
        <span
          className={cx(
            "flex items-center justify-end gap-0.5 has-[[aria-expanded=true]]:opacity-100",
            selected ? undefined : revealOnRow,
          )}
          data-row-actions=""
        >
          {isFile ? (
            <span className="hidden items-center gap-0.5 sm:flex">
              <IconButton icon={<Send />} label={t("drive.table.share")} onClick={() => handlers.share(entry)} />
              <IconButton
                icon={<Download />}
                label={t("drive.action.download")}
                onClick={() => handlers.download(entry)}
              />
            </span>
          ) : null}
          <DriveEntryMenu entry={entry} handlers={handlers} />
        </span>
      </article>
    </ActionContextMenu>
  );
}
