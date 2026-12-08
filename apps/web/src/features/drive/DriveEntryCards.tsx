import { MoreHorizontal } from "lucide-react";
import type { KeyboardEvent as ReactKeyboardEvent } from "react";

import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Badge } from "../../components/Badge";
import { CheckboxBox } from "../../components/Checkbox";
import { Menu } from "../../components/Menu";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatDate } from "../../lib/format";
import { quickLookKeyHandlers } from "../quicklook/quickLookModel";
import { entryKindLabel, entryMeta, listColumns } from "./driveBrowserModel";
import type { EntryHandlers } from "./driveHandlers";
import { driveEntryMenu, isMediaEntry, renameShortcut } from "./driveMenus";
import type { DriveEntry } from "./driveModel";
import { formatBytes, isIndexingState, isPartialFailureState } from "./driveModel";
import { FileTypeIcon } from "./FileTypeIcon";
import { useEntryDragAndDrop } from "./useEntryDragAndDrop";

export type EntryCardProps = {
  entry: DriveEntry;
  handlers: EntryHandlers;
  onToggleSelection: (entry: DriveEntry) => void;
  searchMode: boolean;
  selected: boolean;
  selectionMode: boolean;
};

export function DriveGridCard({
  entry,
  handlers,
  onToggleSelection,
  searchMode,
  selected,
  selectionMode,
}: EntryCardProps) {
  const dnd = useEntryDragAndDrop(entry, handlers);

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
        {...dnd.props}
        className={cx(
          "group/card relative flex h-full min-h-0 flex-col rounded-lg p-1.5 transition-colors duration-150",
          selected || dnd.over ? "bg-accent-soft ring-2 ring-inset ring-accent" : "hover:bg-hover",
        )}
      >
        <button
          aria-label={`${t("drive.action.open")} ${entry.name}`}
          className="focus-ring flex min-h-0 min-w-0 flex-1 flex-col rounded-md text-left"
          onClick={() => openEntry(entry, handlers)}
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
          <span className="grid min-w-0 gap-0.5 px-1 pb-0.5 pr-9 pt-2">
            <span className="truncate text-sm font-medium text-ink">{entry.name}</span>
            <span className="truncate text-xs text-ink-subtle">
              {searchMode && entry.reason ? entry.reason : entryMeta(entry)}
            </span>
          </span>
        </button>
        <EntrySelectionCheckbox
          className={cx(
            "absolute left-3 top-3 transition-opacity duration-150",
            selected || selectionMode
              ? "opacity-100"
              : "opacity-0 focus-within:opacity-100 group-hover/card:opacity-100 [@media(hover:none)]:opacity-100",
          )}
          entry={entry}
          onToggle={onToggleSelection}
          selected={selected}
        />
        <div className="absolute bottom-2 right-1.5">
          <DriveEntryMenu entry={entry} handlers={handlers} />
        </div>
      </article>
    </ActionContextMenu>
  );
}

export function DriveListRow({ entry, handlers, onToggleSelection, searchMode, selected }: EntryCardProps) {
  const meta = [entryKindLabel(entry), formatBytes(entry.sizeBytes)].filter(Boolean).join(" · ");
  const dnd = useEntryDragAndDrop(entry, handlers);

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
        {...dnd.props}
        className={cx(
          "grid h-full items-center gap-3 border-b border-line px-3 transition-colors duration-150",
          listColumns,
          dnd.over ? "bg-accent-soft ring-2 ring-inset ring-accent" : selected ? "bg-accent-soft" : "hover:bg-hover",
        )}
      >
        <EntrySelectionCheckbox entry={entry} onToggle={onToggleSelection} selected={selected} />
        <button
          aria-label={`${t("drive.action.open")} ${entry.name}`}
          className="focus-ring flex h-11 min-w-0 items-center gap-3 rounded-sm text-left"
          onClick={() => openEntry(entry, handlers)}
          type="button"
          {...entryKeyHandlers(entry, handlers)}
        >
          <FileTypeIcon
            mimeType={entry.mimeType}
            name={entry.name}
            previewSrc={entry.thumbnailUrl}
            size="list"
            type={entry.kind}
          />
          <span className="grid min-w-0 gap-0.5">
            <span className="truncate text-base font-medium text-ink">{entry.name}</span>
            <span className="flex min-w-0 items-center gap-2 text-xs text-ink-subtle">
              {searchMode && entry.reason ? <span className="truncate">{entry.reason}</span> : null}
              {!searchMode || !entry.reason ? <span className="truncate sm:hidden">{meta}</span> : null}
              <EntryStateBadge entry={entry} />
            </span>
          </span>
        </button>
        <span className="hidden truncate text-sm text-ink-muted sm:block">{entryKindLabel(entry)}</span>
        <span className="hidden text-right text-sm tabular-nums text-ink-muted sm:block">
          {formatBytes(entry.sizeBytes) || "—"}
        </span>
        <span className="hidden truncate text-sm text-ink-muted lg:block">{formatDate(entry.updatedAt)}</span>
        <DriveEntryMenu entry={entry} handlers={handlers} />
      </article>
    </ActionContextMenu>
  );
}

function EntrySelectionCheckbox({
  className,
  entry,
  onToggle,
  selected,
}: {
  className?: string;
  entry: DriveEntry;
  onToggle: (entry: DriveEntry) => void;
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
        onChange={() => onToggle(entry)}
      />
    </span>
  );
}

function EntryStateBadge({ className, entry }: { className?: string; entry: DriveEntry }) {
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

/** The `…` button: always the single-entry menu. Hovering or focusing it fetches the albums for media entries. */
function DriveEntryMenu({ entry, handlers }: { entry: DriveEntry; handlers: EntryHandlers }) {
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

/** Folders open on click; files open in Quick Look (click, Enter or Space). */
function openEntry(entry: DriveEntry, handlers: EntryHandlers) {
  if (entry.kind === "folder") {
    handlers.navigate(entry.id);
  } else {
    handlers.quickLook(entry);
  }
}

/** Space is Quick Look for files and does nothing for folders (Enter opens them); F2 renames, Delete trashes. */
function entryKeyHandlers(entry: DriveEntry, handlers: EntryHandlers) {
  const quickLookKeys = quickLookKeyHandlers(() => {
    if (entry.kind === "asset") {
      handlers.quickLook(entry);
    }
  });

  return {
    ...quickLookKeys,
    onKeyDown(event: ReactKeyboardEvent<HTMLElement>) {
      const plain = !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
      if (plain && event.key === renameShortcut) {
        event.preventDefault();
        handlers.rename(entry);
      } else if (plain && event.key === "Delete") {
        event.preventDefault();
        handlers.removeFromKeyboard(entry);
      } else {
        quickLookKeys.onKeyDown(event);
      }
    },
  };
}
