import { ArrowDown, ArrowUp, ChevronRight, Clock, Folder, Pin, PinOff, RotateCw, Star, Upload } from "lucide-react";
import type { DragEvent, ReactNode } from "react";
import { Fragment, useId, useRef, useState } from "react";

import type { DriveAsset, DrivePinnedFolder } from "../../../api/drive";
import { ActionContextMenu } from "../../../components/ActionContextMenu";
import type { MenuItem } from "../../../components/Menu";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { appLocale } from "../../../lib/format";
import type { DriveDragItem } from "../dragMove";
import { activeDriveDragItems, endDriveDrag, startDriveDrag } from "../dragMove";
import { FileTypeIcon } from "../FileTypeIcon";
import { FolderGlyph } from "../FolderTree";
import type { QuickAccessState } from "./useQuickAccess";

/** Marks a drag that started on a pinned row (reordering), on top of the regular Drive drag data. */
export const pinnedDragType = "application/x-bento-pinned-folder";

const recentLimit = 5;

type FolderTarget = { id: string | null; name: string };

export type DriveNavPaneProps = {
  currentFolderId: string | null;
  /** Right-click entries for a pinned folder; "Mover arriba/abajo" and "Quitar de fijadas" are appended. */
  folderMenu: (folder: FolderTarget) => MenuItem[];
  onNavigate: (folderId: string | null) => void;
  onOpenAsset: (asset: DriveAsset) => void;
  /** A pin or reorder from a drop or the menu failed (the hook already rolled it back). */
  onPinError?: () => void;
  onUnpinError?: () => void;
  quickAccess: QuickAccessState;
  /** The folder tree, rendered under "Carpetas" (`FolderTree` with `embedded`). */
  tree: ReactNode;
};

/**
 * Drive navigation column: Fijadas, Recientes, Destacados and the folder tree.
 * Contract: docs/design/drive-explorer.md.
 */
export function DriveNavPane({
  currentFolderId,
  folderMenu,
  onNavigate,
  onOpenAsset,
  onPinError,
  onUnpinError,
  quickAccess,
  tree,
}: DriveNavPaneProps) {
  const [pinHint, setPinHint] = useState(false);
  const data = quickAccess.data;
  const waiting = !data && quickAccess.loading;

  return (
    <aside
      aria-label={t("drive.nav.label")}
      className="hidden w-64 shrink-0 flex-col overflow-hidden rounded-lg bg-subtle lg:flex"
    >
      <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2">
        <div className="flex flex-col gap-2">
          <NavSection
            badge={
              pinHint ? (
                <span
                  aria-hidden="true"
                  className="inline-flex h-5 items-center gap-1 rounded-full bg-accent px-1.5 text-[11px] font-semibold text-on-accent"
                >
                  <Pin className="size-3" />
                  {t("drive.nav.pin")}
                </span>
              ) : null
            }
            icon={<Pin aria-hidden="true" className="size-3.5 shrink-0" />}
            title={t("drive.nav.pinned")}
          >
            {data ? (
              <PinnedList
                currentFolderId={currentFolderId}
                folderMenu={folderMenu}
                onNavigate={onNavigate}
                onPinError={onPinError}
                onPinHintChange={setPinHint}
                onUnpinError={onUnpinError}
                pinned={data.pinned}
                quickAccess={quickAccess}
              />
            ) : waiting ? (
              <SectionSkeleton />
            ) : quickAccess.error ? (
              <p className="flex flex-wrap items-center gap-x-1.5 px-2 py-1 text-xs text-ink-subtle">
                <span>{t("drive.nav.error")}</span>
                <button
                  className="focus-ring inline-flex items-center gap-1 rounded-xs font-medium text-accent-ink hover:underline"
                  onClick={() => void quickAccess.refetch()}
                  type="button"
                >
                  <RotateCw aria-hidden="true" className="size-3" />
                  {t("drive.nav.retry")}
                </button>
              </p>
            ) : null}
          </NavSection>

          <NavSection icon={<Clock aria-hidden="true" className="size-3.5 shrink-0" />} title={t("drive.nav.recent")}>
            {data ? (
              <AssetList
                assets={data.recent.slice(0, recentLimit)}
                empty={t("drive.nav.recentEmpty")}
                onOpenAsset={onOpenAsset}
                showDate
              />
            ) : waiting ? (
              <SectionSkeleton />
            ) : null}
          </NavSection>

          {/* Quiet by default: starring is optional, so an empty "Destacados" stays out of the way. */}
          {data && data.starred.length === 0 ? null : (
            <NavSection icon={<Star aria-hidden="true" className="size-3.5 shrink-0" />} title={t("drive.nav.starred")}>
              {data ? (
                <AssetList assets={data.starred} empty="" onOpenAsset={onOpenAsset} />
              ) : waiting ? (
                <SectionSkeleton />
              ) : null}
            </NavSection>
          )}

          <NavSection icon={<Folder aria-hidden="true" className="size-3.5 shrink-0" />} title={t("drive.nav.folders")}>
            {tree}
          </NavSection>
        </div>
      </div>
      <p className="flex shrink-0 gap-2 border-t border-line px-4 py-3 text-xs text-ink-subtle">
        <Upload aria-hidden="true" className="mt-px size-3.5 shrink-0" />
        <span>{t("drive.upload.dropHint")}</span>
      </p>
    </aside>
  );
}

type NavSectionProps = {
  badge?: ReactNode;
  children: ReactNode;
  icon: ReactNode;
  title: string;
};

function NavSection({ badge, children, icon, title }: NavSectionProps) {
  const [open, setOpen] = useState(true);
  const headingId = useId();
  const bodyId = useId();

  return (
    <section aria-labelledby={headingId}>
      <h2 className="m-0" id={headingId}>
        <button
          aria-controls={bodyId}
          aria-expanded={open}
          className="focus-ring flex h-7 w-full items-center gap-1.5 rounded-xs px-2 text-left text-xs font-medium text-ink-subtle hover:text-ink"
          onClick={() => setOpen((value) => !value)}
          type="button"
        >
          {icon}
          <span className="min-w-0 flex-1 truncate">{title}</span>
          {badge}
          <ChevronRight
            aria-hidden="true"
            className={cx("size-3.5 shrink-0 transition-transform duration-150", open ? "rotate-90" : undefined)}
          />
        </button>
      </h2>
      <div hidden={!open} id={bodyId}>
        {children}
      </div>
    </section>
  );
}

function SectionSkeleton() {
  return (
    <div aria-busy="true" className="grid gap-1 px-2 py-1">
      <span className="sr-only">{t("drive.nav.loading")}</span>
      <span aria-hidden="true" className="h-5 w-3/4 animate-pulse rounded-xs bg-hover" />
      <span aria-hidden="true" className="h-5 w-1/2 animate-pulse rounded-xs bg-hover" />
    </div>
  );
}

const rowClass =
  "focus-ring flex h-8 w-full min-w-0 items-center gap-2 rounded-sm px-2 text-left text-sm font-medium transition-[background-color,color,box-shadow,opacity] duration-150";
const idleRowClass =
  "text-ink-muted hover:bg-hover hover:text-ink group-data-[state=open]:bg-hover group-data-[state=open]:text-ink";

type DropState = { before: string | null; mode: "pin" | "reorder" };

type PinnedListProps = {
  currentFolderId: string | null;
  folderMenu: DriveNavPaneProps["folderMenu"];
  onNavigate: (folderId: string | null) => void;
  onPinError?: () => void;
  onPinHintChange: (visible: boolean) => void;
  onUnpinError?: () => void;
  pinned: DrivePinnedFolder[];
  quickAccess: QuickAccessState;
};

function PinnedList({
  currentFolderId,
  folderMenu,
  onNavigate,
  onPinError,
  onPinHintChange,
  onUnpinError,
  pinned,
  quickAccess,
}: PinnedListProps) {
  const [drop, setDropState] = useState<DropState | null>(null);
  const [draggingId, setDraggingId] = useState<string | null>(null);
  const reorderIdRef = useRef<string | null>(null);

  function setDrop(next: DropState | null) {
    setDropState((current) => (current?.before === next?.before && current?.mode === next?.mode ? current : next));
    onPinHintChange(next?.mode === "pin");
  }

  function draggedFolders(): DriveDragItem[] {
    return (activeDriveDragItems() ?? []).filter((item) => item.kind === "folder");
  }

  function nextId(folderId: string): string | null {
    const index = pinned.findIndex((entry) => entry.folder.id === folderId);
    return pinned[index + 1]?.folder.id ?? null;
  }

  /** The pinned row the pointer is over decides the slot: its upper half drops before it, the lower half after. */
  function beforeFor(event: DragEvent<HTMLElement>): string | null {
    const row = event.target instanceof Element ? event.target.closest<HTMLElement>("[data-pinned-id]") : null;
    const rowId = row?.dataset.pinnedId;
    if (!row || !rowId) {
      return null;
    }
    const rect = row.getBoundingClientRect();
    return event.clientY > rect.top + rect.height / 2 ? nextId(rowId) : rowId;
  }

  function clearDrag() {
    reorderIdRef.current = null;
    setDraggingId(null);
    setDrop(null);
  }

  async function pinAll(folders: DriveDragItem[], before: string | null) {
    try {
      for (const folder of folders) {
        if (folder.id !== before) {
          await quickAccess.pin({ id: folder.id, name: folder.name }, before);
        }
      }
    } catch {
      onPinError?.();
    }
  }

  function move(entry: DrivePinnedFolder, before: string | null) {
    quickAccess.pin({ id: entry.folder.id, name: entry.folder.name }, before).catch(() => onPinError?.());
  }

  function menuFor(entry: DrivePinnedFolder, index: number): MenuItem[] {
    const { id, name } = entry.folder;
    const unpinLabel = t("drive.nav.unpin");
    const own = folderMenu({ id, name }).filter((item) => item.label !== unpinLabel);
    return [
      ...own,
      {
        disabled: index === 0,
        icon: <ArrowUp />,
        id: "nav-pin-up",
        label: t("drive.nav.moveUp"),
        onSelect: () => move(entry, pinned[index - 1]?.folder.id ?? null),
        separatorBefore: own.length > 0,
      },
      {
        disabled: index === pinned.length - 1,
        icon: <ArrowDown />,
        id: "nav-pin-down",
        label: t("drive.nav.moveDown"),
        onSelect: () => move(entry, pinned[index + 2]?.folder.id ?? null),
      },
      {
        icon: <PinOff />,
        id: "nav-unpin",
        label: unpinLabel,
        onSelect: () => {
          quickAccess.unpin(id).catch(() => onUnpinError?.());
        },
      },
    ];
  }

  const reorderId = drop?.mode === "reorder" ? draggingId : null;
  // Dropping a pinned row right where it already is changes nothing, so no insertion line.
  const lineBefore =
    drop && !(reorderId && (drop.before === reorderId || drop.before === nextId(reorderId))) ? drop.before : undefined;
  const dropLine = (
    <li aria-hidden="true" className="relative h-0" data-testid="pinned-drop-line">
      <span className="absolute inset-x-2 -top-px h-0.5 rounded-full bg-accent" />
    </li>
  );

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: pointer drag and drop; the row menu's "Mover arriba/abajo" and the folder menu's "Fijar" are the keyboard path
    <div
      className={cx("rounded-sm pb-1", drop?.mode === "pin" ? "bg-accent-soft/60" : undefined)}
      data-drop-target={drop ? "" : undefined}
      onDragLeave={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
          setDrop(null);
        }
      }}
      onDragOver={(event) => {
        const folders = draggedFolders();
        if (folders.length === 0) {
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        if (event.dataTransfer) {
          event.dataTransfer.dropEffect = "move";
        }
        const reordering = folders.length === 1 && folders[0].id === reorderIdRef.current;
        setDrop({ before: beforeFor(event), mode: reordering ? "reorder" : "pin" });
      }}
      onDrop={(event) => {
        const folders = draggedFolders();
        if (folders.length === 0) {
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        const before = beforeFor(event);
        endDriveDrag();
        clearDrag();
        void pinAll(folders, before);
      }}
    >
      {pinned.length === 0 ? <p className="px-2 py-1.5 text-xs text-ink-subtle">{t("drive.nav.pinnedEmpty")}</p> : null}
      <ul aria-label={t("drive.nav.pinned")} className="grid grid-cols-1 gap-px">
        {pinned.map((entry, index) => {
          const { id, name } = entry.folder;
          const isCurrent = id === currentFolderId;
          return (
            <Fragment key={id}>
              {lineBefore === id ? dropLine : null}
              <li data-pinned-id={id}>
                <ActionContextMenu items={() => menuFor(entry, index)} label={`${t("drive.action.menu")} ${name}`}>
                  {/* biome-ignore lint/a11y/noStaticElementInteractions: pointer drag to reorder; the row menu is the keyboard path */}
                  <div
                    className="group rounded-sm"
                    draggable
                    onDragEnd={() => {
                      endDriveDrag();
                      clearDrag();
                    }}
                    onDragStart={(event) => {
                      startDriveDrag(event, [{ id, kind: "folder", name, parentId: entry.folder.parent_id }]);
                      event.dataTransfer?.setData(pinnedDragType, id);
                      reorderIdRef.current = id;
                      setDraggingId(id);
                    }}
                  >
                    <button
                      aria-current={isCurrent ? "true" : undefined}
                      className={cx(
                        rowClass,
                        isCurrent ? "bg-raised text-ink shadow-xs ring-1 ring-line" : idleRowClass,
                        draggingId === id ? "opacity-50" : undefined,
                      )}
                      onClick={() => onNavigate(id)}
                      title={name}
                      type="button"
                    >
                      <FolderGlyph open={isCurrent} root={false} />
                      <span className="truncate">{name}</span>
                    </button>
                  </div>
                </ActionContextMenu>
              </li>
            </Fragment>
          );
        })}
        {drop && lineBefore === null ? dropLine : null}
      </ul>
    </div>
  );
}

type AssetListProps = {
  assets: DriveAsset[];
  empty: string;
  onOpenAsset: (asset: DriveAsset) => void;
  showDate?: boolean;
};

function AssetList({ assets, empty, onOpenAsset, showDate = false }: AssetListProps) {
  if (assets.length === 0) {
    return <p className="px-2 py-1.5 text-xs text-ink-subtle">{empty}</p>;
  }

  return (
    <ul className="grid grid-cols-1 gap-px">
      {assets.map((asset) => (
        <li key={asset.id}>
          <button
            className={cx(rowClass, idleRowClass)}
            onClick={() => onOpenAsset(asset)}
            title={asset.filename}
            type="button"
          >
            <span className="grid size-5 shrink-0 place-items-center [&>span]:size-5 [&>span]:rounded-xs [&_svg]:size-3.5">
              <FileTypeIcon mimeType={asset.mime_type} name={asset.filename} size="list" type="asset" />
            </span>
            <span className="min-w-0 flex-1 truncate">{asset.filename}</span>
            {showDate ? (
              <time
                className="shrink-0 text-[11px] font-normal tabular-nums text-ink-subtle"
                dateTime={asset.updated_at}
              >
                {shortWhen(asset.updated_at)}
              </time>
            ) : null}
          </button>
        </li>
      ))}
    </ul>
  );
}

/** "9:41" today, "ayer", "4 dic" this year, "4 dic 2025" before. */
export function shortWhen(value: string, now: Date = new Date()): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) {
    return "";
  }
  const locale = appLocale();
  if (sameDay(date, now)) {
    return new Intl.DateTimeFormat(locale, { hour: "numeric", minute: "2-digit" }).format(date);
  }
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  if (sameDay(date, yesterday)) {
    return t("drive.nav.yesterday");
  }
  return new Intl.DateTimeFormat(locale, {
    day: "numeric",
    month: "short",
    ...(date.getFullYear() === now.getFullYear() ? {} : { year: "numeric" }),
  }).format(date);
}

function sameDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
}
