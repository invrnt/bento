import { ArchiveRestore, MoreHorizontal, Trash2, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";

import { absoluteApiPath } from "../../api/client";
import type { TrashItem } from "../../api/trash";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Button } from "../../components/Button";
import { CheckboxBox } from "../../components/Checkbox";
import { Dialog } from "../../components/Dialog";
import { IconButton } from "../../components/IconButton";
import type { MenuItem } from "../../components/Menu";
import { Menu } from "../../components/Menu";
import { PageHeader } from "../../components/PageHeader";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { showToast } from "../../components/Toast";
import { VirtualList } from "../../components/VirtualList";
import { t } from "../../i18n/dictionary";
import { checkRange } from "../../lib/checkRange";
import { cx } from "../../lib/cx";
import { formatBytes, formatDate, formatDay, formatMessage, formatPlural } from "../../lib/format";
import { FileTypeIcon } from "../drive/FileTypeIcon";
import { errorCode } from "../onboarding/apiErrors";
import { formatRelativeTime } from "../onboarding/format";
import { useCurrentSpace, useSpaceApis } from "../spaces/SpaceContext";
import { trashItemActions, trashListActions } from "./trashActions";
import { usePurgeRule } from "./usePurgeRule";
import type { TrashApi } from "./useTrash";
import { keptCount, useTrash } from "./useTrash";

export type TrashPageProps = {
  api?: TrashApi;
  /** Clock used for "se borrará pronto" emphasis; injectable for tests. */
  now?: Date;
};

type RowContextMenu = { heading?: string; items: MenuItem[]; onOpenChange: (open: boolean) => void };

/** `kept`: chosen items that stay, because only whoever added them or the organizer may delete them. */
type Confirmation = { ids: string[]; kept: number; type: "purge" } | { type: "empty" };

const keptKeys = { one: "trash.kept.one", other: "trash.kept.other" } as const;
const purgedKeys = { one: "trash.toast.purged.one", other: "trash.toast.purged.other" } as const;

const soonMs = 3 * 24 * 60 * 60 * 1000;

export function TrashPage({ api: givenApi, now }: TrashPageProps) {
  const spaceApis = useSpaceApis();
  const api = givenApi ?? spaceApis.trash;
  const trash = useTrash(api);
  const { canPurge, limited, owner } = usePurgeRule();
  const inSharedSpace = useCurrentSpace().shared !== null;
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const anchorRef = useRef<string | null>(null);
  const [confirmation, setConfirmation] = useState<Confirmation | null>(null);
  const [busy, setBusy] = useState(false);
  const items = trash.items;
  const selectedIds = useMemo(
    () => items.filter((item) => selected.has(item.id)).map((item) => item.id),
    [items, selected],
  );
  const allSelected = items.length > 0 && selectedIds.length === items.length;
  const someSelected = selectedIds.length > 0 && !allSelected;
  const totalBytes = useMemo(() => items.reduce((sum, item) => sum + (item.size_bytes || 0), 0), [items]);

  const notOurs = items.filter((item) => !canPurge(item)).length;
  // With more pages there may be something of this person further down.
  const canEmpty = items.length > notOurs || trash.nextCursor !== null;
  const purgeableIds = selectedIds.filter((id) => items.some((item) => item.id === id && canPurge(item)));

  function askPurge(ids: string[], chosen = ids.length) {
    setConfirmation({ ids, kept: chosen - ids.length, type: "purge" });
  }

  function failed(caught: unknown) {
    showToast({
      message: errorCode(caught) === "space_purge_not_allowed" ? onlyTheirs(owner) : t("trash.toast.failed"),
      tone: "danger",
    });
  }

  /** Checkbox click: toggles `id` and anchors Shift ranges there; Shift+click applies the box's state from the anchor. */
  function check(id: string, shift: boolean) {
    const ids = items.map((item) => item.id);
    const anchor = anchorRef.current ? ids.indexOf(anchorRef.current) : -1;
    const index = ids.indexOf(id);
    if (shift && anchor >= 0 && index >= 0 && anchor !== index) {
      setSelected((current) => checkRange(current, ids, anchor, index));
      return;
    }
    anchorRef.current = id;
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }

  function nameOf(ids: string[]) {
    return items.find((item) => item.id === ids[0])?.name ?? "";
  }

  async function restore(ids: string[]) {
    const name = nameOf(ids);
    try {
      await trash.restore(ids);
      setSelected((current) => without(current, ids));
      showToast({
        message: formatPlural(
          ids.length,
          { one: "trash.toast.restored.one", other: "trash.toast.restored.other" },
          { name },
        ),
        tone: "success",
      });
    } catch {
      showToast({ message: t("trash.toast.failed"), tone: "danger" });
    }
  }

  async function confirm() {
    if (!confirmation) {
      return;
    }

    setBusy(true);
    try {
      if (confirmation.type === "empty") {
        const result = await trash.empty();
        const kept = keptCount(result);
        setSelected(new Set());
        showToast({
          icon: <Trash2 />,
          message: kept > 0 ? purgedWithKept(result.purged, kept) : t("trash.toast.emptied"),
        });
      } else {
        const name = nameOf(confirmation.ids);
        const result = await trash.purge(confirmation.ids);
        const kept = keptCount(result);
        setSelected((current) => without(current, confirmation.ids));
        showToast({
          icon: <Trash2 />,
          message:
            kept > 0
              ? purgedWithKept(result.purged, kept)
              : formatPlural(confirmation.ids.length, purgedKeys, { name }),
        });
      }
      setConfirmation(null);
    } catch (caught) {
      failed(caught);
    } finally {
      setBusy(false);
    }
  }

  /**
   * Right-click menu of one row: the whole selection when the row is part of a multi-selection, otherwise that item.
   * Right-clicking a row outside the selection replaces the selection with it.
   */
  function rowContextMenu(item: TrashItem): RowContextMenu {
    const onOpenChange = (open: boolean) => {
      if (open && selectedIds.length > 0 && !selected.has(item.id)) {
        setSelected(new Set([item.id]));
      }
    };
    if (selected.has(item.id) && selectedIds.length > 1) {
      const ids = selectedIds;
      return {
        heading: formatPlural(ids.length, { one: "trash.selection.one", other: "trash.selection.other" }),
        items: trashItemActions({
          onPurge: purgeableIds.length > 0 ? () => askPurge(purgeableIds, ids.length) : undefined,
          onRestore: () => void restore(ids),
        }),
        onOpenChange,
      };
    }
    return {
      items: trashItemActions({
        onPurge: canPurge(item) ? () => askPurge([item.id]) : undefined,
        onRestore: () => void restore([item.id]),
      }),
      onOpenChange,
    };
  }

  async function loadMore() {
    if (!(await trash.loadMore())) {
      showToast({ message: t("trash.toast.failed"), tone: "danger" });
    }
  }

  const staysText = confirmation ? whatStays(confirmation, notOurs, limited && trash.nextCursor !== null) : null;

  return (
    <section aria-labelledby="trash-title" className="flex flex-1 flex-col gap-5">
      <PageHeader
        actions={
          items.length > 0 && canEmpty ? (
            <Button leadingIcon={<Trash2 />} onClick={() => setConfirmation({ type: "empty" })} variant="danger-ghost">
              {t("trash.emptyAction")}
            </Button>
          ) : null
        }
        description={t("trash.subtitle")}
        title={t("trash.title")}
        titleId="trash-title"
      />

      {trash.status === "loading" ? <LoadingState label={t("trash.loading")} /> : null}
      {trash.status === "error" ? <ErrorState body={t("trash.error")} onRetry={() => void trash.reload()} /> : null}

      {trash.status === "ready" && items.length === 0 ? (
        <EmptyState
          body={t("trash.emptyState.body")}
          className="flex-1"
          icon={<Trash2 />}
          title={t("trash.emptyState.title")}
        />
      ) : null}

      {trash.status === "ready" && items.length > 0 ? (
        <>
          <SelectAll
            allSelected={allSelected}
            count={items.length}
            onToggle={() => setSelected(allSelected ? new Set() : new Set(items.map((item) => item.id)))}
            someSelected={someSelected}
            totalBytes={totalBytes}
          />
          <ActionContextMenu
            disabled={!canEmpty}
            items={trashListActions({ onEmpty: () => setConfirmation({ type: "empty" }) })}
            label={t("trash.listLabel")}
          >
            <div className="relative min-h-[24rem] flex-1 overflow-hidden rounded-lg border border-line bg-raised shadow-xs">
              <VirtualList
                ariaLabel={t("trash.listLabel")}
                estimateSize={limited ? 96 : 64}
                fill
                getKey={(item) => item.id}
                items={items}
                renderItem={(item) => (
                  <TrashRow
                    contextMenu={rowContextMenu(item)}
                    inSharedSpace={inSharedSpace}
                    item={item}
                    note={canPurge(item) ? null : onlyTheirs(owner)}
                    now={now}
                    onPurge={canPurge(item) ? () => askPurge([item.id]) : undefined}
                    onRestore={() => void restore([item.id])}
                    onToggle={(shift) => check(item.id, shift)}
                    selected={selected.has(item.id)}
                  />
                )}
              />
            </div>
          </ActionContextMenu>
          {trash.nextCursor ? (
            <div className="flex justify-center">
              <Button loading={trash.loadingMore} onClick={() => void loadMore()} variant="ghost">
                {t("trash.loadMore")}
              </Button>
            </div>
          ) : null}
        </>
      ) : null}

      {selectedIds.length > 0 ? (
        <section
          aria-label={t("trash.selectionLabel")}
          className="fixed bottom-5 left-1/2 z-30 flex max-w-[calc(100vw-1.5rem)] -translate-x-1/2 animate-slide-up items-center gap-1 rounded-xl border border-line bg-raised p-1.5 pl-4 shadow-lg md:left-[calc(50%+7.5rem)]"
        >
          <span className="whitespace-nowrap text-base font-medium tabular-nums text-ink">
            {formatPlural(selectedIds.length, { one: "trash.selection.one", other: "trash.selection.other" })}
          </span>
          <span aria-hidden="true" className="mx-2 h-5 w-px shrink-0 bg-line" />
          <Button leadingIcon={<ArchiveRestore />} onClick={() => void restore(selectedIds)} size="sm" variant="ghost">
            {t("trash.restore")}
          </Button>
          {purgeableIds.length > 0 ? (
            <Button
              leadingIcon={<Trash2 />}
              onClick={() => askPurge(purgeableIds, selectedIds.length)}
              size="sm"
              variant="danger-ghost"
            >
              {t("trash.purge")}
            </Button>
          ) : null}
          <IconButton icon={<X />} label={t("trash.clearSelection")} onClick={() => setSelected(new Set())} />
        </section>
      ) : null}

      <Dialog
        actions={
          <>
            <Button onClick={() => setConfirmation(null)} variant="ghost">
              {t("trash.cancel")}
            </Button>
            <Button
              data-autofocus
              leadingIcon={<Trash2 />}
              loading={busy}
              onClick={() => void confirm()}
              variant="danger"
            >
              {confirmation?.type === "empty" ? t("trash.emptyAction") : t("trash.purge")}
            </Button>
          </>
        }
        description={
          confirmation?.type === "purge"
            ? confirmation.ids.length === 1
              ? nameOf(confirmation.ids)
              : formatPlural(confirmation.ids.length, { one: "trash.count.one", other: "trash.count.other" })
            : formatPlural(items.length - notOurs, { one: "trash.count.one", other: "trash.count.other" })
        }
        icon={<Trash2 />}
        onOpenChange={(open) => {
          if (!open && !busy) {
            setConfirmation(null);
          }
        }}
        open={confirmation !== null}
        title={confirmation?.type === "empty" ? t("trash.emptyDialog.title") : t("trash.purgeDialog.title")}
        tone="danger"
      >
        <p>{confirmBody(confirmation, inSharedSpace)}</p>
        {staysText ? <p className="mt-3 font-medium text-ink">{staysText}</p> : null}
      </Dialog>
    </section>
  );
}

/** "Solo quien lo añadió o Ana puede borrarlo para siempre." */
function onlyTheirs(owner: string | null): string {
  return owner ? formatMessage("trash.onlyTheirs", { owner }) : t("trash.onlyTheirs.noOwner");
}

/** What was deleted, if anything, and what stayed. */
function purgedWithKept(purged: number, kept: number): string {
  const stayed = formatPlural(kept, keptKeys);
  // Which ones is not told, so a single one has no name here.
  const deleted = purged === 1 ? t("trash.toast.purged.unnamed") : formatPlural(purged, purgedKeys);
  return purged > 0 ? `${deleted}. ${stayed}` : stayed;
}

function confirmBody(confirmation: Confirmation | null, inSharedSpace: boolean): string {
  if (confirmation?.type === "empty") {
    return t(inSharedSpace ? "trash.emptyDialog.sharedBody" : "trash.emptyDialog.body");
  }
  return t(inSharedSpace ? "trash.purgeDialog.sharedBody" : "trash.purgeDialog.body");
}

/** The dialog's line about what is left for others; `more`: there are pages that were not counted. */
function whatStays(confirmation: Confirmation, notOurs: number, more: boolean): string | null {
  if (confirmation.type === "empty" && more) return t("trash.kept.some");
  const count = confirmation.type === "empty" ? notOurs : confirmation.kept;
  return count > 0 ? formatPlural(count, keptKeys) : null;
}

function SelectAll({
  allSelected,
  count,
  onToggle,
  someSelected,
  totalBytes,
}: {
  allSelected: boolean;
  count: number;
  onToggle: () => void;
  someSelected: boolean;
  totalBytes: number;
}) {
  const ref = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (ref.current) {
      ref.current.indeterminate = someSelected;
    }
  }, [someSelected]);

  return (
    <div className="-mb-2 flex h-8 items-center justify-between gap-3 px-3">
      {/* biome-ignore lint/a11y/noLabelWithoutControl: the label wraps CheckboxBox, which renders the native input */}
      <label className="inline-flex cursor-pointer select-none items-center gap-2.5 text-sm font-medium text-ink-muted transition-colors hover:text-ink">
        <CheckboxBox aria-label={t("trash.selectAll")} checked={allSelected} onChange={onToggle} ref={ref} />
        <span>{t("trash.selectAll")}</span>
      </label>
      <span className="text-sm tabular-nums text-ink-subtle">
        {[formatPlural(count, { one: "trash.count.one", other: "trash.count.other" }), formatBytes(totalBytes)]
          .filter(Boolean)
          .join(" · ")}
      </span>
    </div>
  );
}

function TrashRow({
  contextMenu,
  inSharedSpace,
  item,
  note,
  now,
  onPurge,
  onRestore,
  onToggle,
  selected,
}: {
  contextMenu: RowContextMenu;
  inSharedSpace: boolean;
  item: TrashItem;
  /** Why it cannot be deleted forever from here. */
  note: string | null;
  now?: Date;
  onPurge?: () => void;
  onRestore: () => void;
  /** `shift`: the click held Shift, to check a range. */
  onToggle: (shift: boolean) => void;
  selected: boolean;
}) {
  const purgeTime = new Date(item.purge_at).getTime();
  const purgeSoon = Number.isFinite(purgeTime) && purgeTime - (now ?? new Date()).getTime() < soonMs;
  const purgeText = formatMessage("trash.purgeOn", { date: shortDay(item.purge_at, now) });
  const size = item.type === "folder" ? t("drive.item.folder") : formatBytes(item.size_bytes);

  return (
    <ActionContextMenu
      heading={contextMenu.heading}
      items={contextMenu.items}
      label={contextMenu.heading ?? formatMessage("trash.actions", { name: item.name })}
      onOpenChange={contextMenu.onOpenChange}
    >
      <article
        className={cx(
          "grid h-full grid-cols-[1rem_2.25rem_minmax(0,1fr)_auto] items-center gap-3 border-b border-line px-3 transition-colors duration-150 sm:grid-cols-[1rem_2.25rem_minmax(0,1fr)_minmax(12rem,max-content)_auto]",
          selected ? "bg-accent-soft" : "hover:bg-hover",
        )}
      >
        <CheckboxBox
          aria-label={formatMessage(selected ? "trash.unselect" : "trash.select", { name: item.name })}
          checked={selected}
          onChange={(event) => onToggle((event.nativeEvent as MouseEvent).shiftKey === true)}
        />
        <FileTypeIcon
          name={item.name}
          previewSrc={item.thumbnail_url ? absoluteApiPath(item.thumbnail_url) : null}
          size="list"
          type={item.type === "folder" ? "folder" : "asset"}
        />
        <div className="grid min-w-0 gap-0.5">
          <span className="truncate text-base font-medium text-ink">{item.name}</span>
          <span className="truncate text-xs tabular-nums text-ink-subtle">
            {/* On a phone the line is for who deleted it and when. */}
            {size ? <span className="max-sm:hidden">{size} · </span> : null}
            {deletedText(item, inSharedSpace, now)}
          </span>
          <span
            className={cx(
              "text-xs tabular-nums sm:hidden",
              purgeSoon ? "font-medium text-warning-ink" : "text-ink-subtle",
            )}
          >
            {purgeText}
          </span>
          {note ? <span className="line-clamp-2 text-xs text-ink-muted">{note}</span> : null}
        </div>
        <span
          className={cx(
            "hidden whitespace-nowrap text-sm sm:block",
            purgeSoon ? "font-medium text-warning-ink" : "text-ink-muted",
          )}
        >
          {purgeText}
        </span>
        <div className="flex items-center gap-1">
          <Button
            aria-label={formatMessage("trash.restoreItem", { name: item.name })}
            className="max-sm:px-2"
            leadingIcon={<ArchiveRestore />}
            onClick={onRestore}
            size="sm"
            variant="ghost"
          >
            <span className="hidden sm:inline">{t("trash.restore")}</span>
          </Button>
          <Menu
            items={trashItemActions({ onPurge, onRestore })}
            label={formatMessage("trash.actions", { name: item.name })}
            trigger={<MoreHorizontal aria-hidden="true" />}
            triggerVariant="ghost"
          />
        </div>
      </article>
    </ActionContextMenu>
  );
}

/** "23 ene", with the year when it is another one: it has to fit whole in its column. */
function shortDay(value: string, now: Date = new Date()): string {
  const sameYear = new Date(value).getFullYear() === now.getFullYear();
  return formatDate(value, { day: "numeric", month: "short", ...(sameYear ? {} : { year: "numeric" }) });
}

/** "Eliminado por Carlos · hace 2 días" in a shared space, when it is known who did it. */
function deletedText(item: TrashItem, inSharedSpace: boolean, now?: Date): string {
  const name = inSharedSpace ? item.deleted_by?.name?.trim() : null;
  if (!name) return formatMessage("trash.deletedOn", { date: formatDay(item.deleted_at, now) });
  return formatMessage("trash.deletedBy", { date: formatRelativeTime(item.deleted_at, now?.getTime()), name });
}

function without(set: Set<string>, ids: string[]): Set<string> {
  const next = new Set(set);
  for (const id of ids) {
    next.delete(id);
  }
  return next;
}
