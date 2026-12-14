import { MoreHorizontal, Pin } from "lucide-react";

import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Badge } from "../../components/Badge";
import { CheckboxBox } from "../../components/Checkbox";
import { Menu } from "../../components/Menu";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatMessage } from "../../lib/format";
import { quickLookKeyHandlers } from "../quicklook/quickLookModel";
import { entryMeta } from "./driveBrowserModel";
import type { EntryHandlers } from "./driveHandlers";
import { driveEntryMenu, isMediaEntry } from "./driveMenus";
import type { DriveEntry } from "./driveModel";
import { isIndexingState, isPartialFailureState } from "./driveModel";
import { InlineRename } from "./explorer/InlineRename";
import type { DriveDensity } from "./explorer/types";
import { FileTypeIcon } from "./FileTypeIcon";
import { useEntryDragAndDrop } from "./useEntryDragAndDrop";

// Entry building blocks shared by the grid, the details view (`explorer/DriveDetailsRow.tsx`) and the explorer panes.

export type EntryCardProps = {
  /** Cut with Mod+X and waiting for Mod+V: shown dimmed. */
  cut: boolean;
  entry: DriveEntry;
  handlers: EntryHandlers;
  /** Position in the listing, for keyboard focus (`data-entry-index`) and Shift+click ranges. */
  index: number;
  /** Checkbox click; `shift` extends the range from the selection anchor. */
  onToggleSelection: (entry: DriveEntry, index: number, shift: boolean) => void;
  searchMode: boolean;
  selected: boolean;
  selectionMode: boolean;
};

/** Grid-only extras: inline rename, the pinned marker and density. */
export type DriveGridCardProps = EntryCardProps & {
  density?: DriveDensity;
  onRenameCancel?: () => void;
  onRenameSubmit?: (name: string) => void;
  /** Folder pinned to the navigation pane: a small pin next to the name. */
  pinned?: boolean;
  /** Shows the name as an inline editor; the card cannot be dragged meanwhile. */
  renaming?: boolean;
};

export function DriveGridCard({
  cut,
  density = "comfortable",
  entry,
  handlers,
  index,
  onRenameCancel,
  onRenameSubmit,
  onToggleSelection,
  pinned = false,
  renaming = false,
  searchMode,
  selected,
  selectionMode,
}: DriveGridCardProps) {
  const dnd = useEntryDragAndDrop(entry, handlers);
  const compact = density === "compact";
  const meta = searchMode && entry.reason ? entry.reason : entryMeta(entry);
  const showPin = pinned && entry.kind === "folder";
  const dragProps = renaming
    ? { ...dnd.props, draggable: false, onDragEnd: undefined, onDragStart: undefined }
    : dnd.props;
  const nameArea = cx("grid min-w-0 gap-0.5 px-1 pb-0.5 pr-9", compact ? "pt-1.5" : "pt-2");
  const metaLine = <span className={cx("truncate text-ink-subtle", compact ? "text-2xs" : "text-xs")}>{meta}</span>;

  return (
    <ActionContextMenu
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
        {...dragProps}
        className={cx(
          "group/card relative flex h-full min-h-0 flex-col rounded-lg transition-[background-color,opacity] duration-150",
          compact ? "p-1" : "p-1.5",
          cut && "opacity-50",
          selected || dnd.over ? "bg-accent-soft ring-2 ring-inset ring-accent" : "hover:bg-hover",
        )}
      >
        <button
          aria-label={`${t("drive.action.open")} ${entry.name}`}
          className="focus-ring flex min-h-0 min-w-0 flex-1 flex-col rounded-md text-left"
          data-entry-index={index}
          onClick={(event) => handlers.activate(entry, index, event)}
          type="button"
          {...entryKeyHandlers(entry, handlers)}
        >
          <span className="relative grid min-h-0 w-full flex-1 place-items-center overflow-hidden rounded-md bg-sunken">
            <FileTypeIcon
              mimeType={entry.mimeType}
              name={entry.name}
              previewSrc={entry.thumbnailUrl}
              type={entry.kind}
            />
            <EntryStateBadge className="absolute bottom-2 left-2" entry={entry} />
          </span>
          {renaming ? null : (
            <span className={nameArea}>
              <span className="flex min-w-0 items-center gap-1">
                <span className={cx("truncate font-medium text-ink", compact ? "text-xs" : "text-sm")}>
                  {entry.name}
                </span>
                {showPin ? <PinnedMarker /> : null}
              </span>
              {metaLine}
            </span>
          )}
        </button>
        {renaming ? (
          <div className={nameArea}>
            {/* -my-1: the 28px editor takes the 20px name line's place without moving the preview. */}
            <div className="-my-1 flex min-w-0 items-center gap-1">
              <InlineRename
                kind={entry.kind}
                label={formatMessage("drive.rename.label", { name: entry.name })}
                onCancel={() => onRenameCancel?.()}
                onSubmit={(name) => onRenameSubmit?.(name)}
                value={entry.name}
              />
            </div>
            {metaLine}
          </div>
        ) : null}
        <EntrySelectionCheckbox
          className={cx(
            "absolute transition-opacity duration-150",
            compact ? "left-2.5 top-2.5" : "left-3 top-3",
            selected || selectionMode
              ? "opacity-100"
              : "opacity-0 focus-within:opacity-100 group-hover/card:opacity-100 [@media(hover:none)]:opacity-100",
          )}
          entry={entry}
          index={index}
          onToggle={onToggleSelection}
          selected={selected}
        />
        <div className={cx("absolute", compact ? "bottom-1.5 right-1" : "bottom-2 right-1.5")}>
          <DriveEntryMenu entry={entry} handlers={handlers} />
        </div>
      </article>
    </ActionContextMenu>
  );
}

function PinnedMarker() {
  return (
    <span className="inline-flex shrink-0 text-ink-subtle">
      <Pin aria-hidden="true" className="size-3.5" />
      <span className="sr-only">{t("drive.rename.pinned")}</span>
    </span>
  );
}

export function EntrySelectionCheckbox({
  className,
  entry,
  index,
  onToggle,
  selected,
}: {
  className?: string;
  entry: DriveEntry;
  index: number;
  onToggle: (entry: DriveEntry, index: number, shift: boolean) => void;
  selected: boolean;
}) {
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: pointer-only helper (backdrop/propagation guard)
    // biome-ignore lint/a11y/noStaticElementInteractions: pointer-only helper (backdrop/propagation guard); keyboard has its own path
    <span className={cx("z-10 inline-flex", className)} onClick={(event) => event.stopPropagation()}>
      <CheckboxBox
        aria-label={`${selected ? t("drive.selection.unselect") : t("drive.selection.select")} ${entry.name}`}
        boxClassName="rounded-[5px] shadow-sm"
        checked={selected}
        // A pointer or Space toggle reaches onChange as a click, which carries Shift.
        onChange={(event) => onToggle(entry, index, (event.nativeEvent as MouseEvent).shiftKey === true)}
      />
    </span>
  );
}

export function EntryStateBadge({ className, entry }: { className?: string; entry: DriveEntry }) {
  if (isPartialFailureState(entry.processingState)) {
    return (
      <Badge className={className} dot tone="warning">
        {t("drive.state.partialFailure")}
      </Badge>
    );
  }

  if (isIndexingState(entry.processingState)) {
    return (
      <Badge className={className} dot pulse tone="warning">
        {t("drive.state.indexing")}
      </Badge>
    );
  }

  return null;
}

/** Folders open on click; files open in Quick Look (click, Enter or Space). */
export function openEntry(entry: DriveEntry, handlers: EntryHandlers) {
  if (entry.kind === "folder") {
    handlers.navigate(entry.id);
  } else {
    handlers.quickLook(entry);
  }
}

/** Space is Quick Look for files and does nothing for folders (Enter opens them). Other keys: `useDriveKeyboard`. */
export function entryKeyHandlers(entry: DriveEntry, handlers: EntryHandlers) {
  return quickLookKeyHandlers(() => {
    if (entry.kind === "asset") {
      handlers.quickLook(entry);
    }
  });
}

/** The `…` button: always the single-entry menu. Hovering or focusing it fetches the albums for media entries. */
export function DriveEntryMenu({ entry, handlers }: { entry: DriveEntry; handlers: EntryHandlers }) {
  const prefetch = isMediaEntry(entry) ? handlers.loadAlbums : undefined;
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: prefetch only; the button inside is the control
    <span className="inline-flex" onFocus={prefetch} onPointerEnter={prefetch}>
      <Menu
        items={driveEntryMenu(entry, handlers)}
        label={`${t("drive.action.menu")} ${entry.name}`}
        trigger={<MoreHorizontal aria-hidden="true" />}
        triggerVariant="ghost"
      />
    </span>
  );
}
