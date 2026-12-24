import { ArrowRightLeft, Download, FolderInput, Trash2, X } from "lucide-react";
import { useEffect, useRef } from "react";

import { Button } from "../../components/Button";
import { CheckboxBox } from "../../components/Checkbox";
import { IconButton } from "../../components/IconButton";
import type { MenuItem } from "../../components/Menu";
import { Menu } from "../../components/Menu";
import { t } from "../../i18n/dictionary";

export function SelectAllBar({
  allVisibleSelected,
  count,
  onToggleAll,
  someVisibleSelected,
}: {
  allVisibleSelected: boolean;
  count: number;
  onToggleAll: () => void;
  someVisibleSelected: boolean;
}) {
  const selectAllRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (selectAllRef.current) {
      selectAllRef.current.indeterminate = someVisibleSelected;
    }
  }, [someVisibleSelected]);

  return (
    <div className="flex h-8 items-center justify-between gap-3 px-3">
      {/* biome-ignore lint/a11y/noLabelWithoutControl: the label wraps CheckboxBox, which renders the native input */}
      <label className="inline-flex cursor-pointer select-none items-center gap-2.5 text-sm font-medium text-ink-muted transition-colors hover:text-ink">
        <CheckboxBox
          aria-label={t("drive.selection.all")}
          checked={allVisibleSelected}
          onChange={onToggleAll}
          ref={selectAllRef}
        />
        <span>{t("drive.selection.all")}</span>
      </label>
      <span className="text-sm tabular-nums text-ink-subtle">
        {count} {t(count === 1 ? "drive.count.one" : "drive.count.many")}
      </span>
    </div>
  );
}

export function SelectionBar({
  downloadableCount,
  onBulkDelete,
  onBulkDownload,
  onBulkMove,
  onClear,
  selectedCount,
  transferItems = [],
}: {
  downloadableCount: number;
  onBulkDelete: () => void;
  onBulkDownload: () => void;
  onBulkMove: () => void;
  onClear: () => void;
  selectedCount: number;
  /** "Copiar a…" and "Mover a…" another space. */
  transferItems?: MenuItem[];
}) {
  return (
    <section
      aria-label={t("drive.selection.label")}
      className="fixed bottom-5 left-1/2 z-30 flex max-w-[calc(100vw-1.5rem)] -translate-x-1/2 animate-slide-up items-center gap-1 rounded-xl border border-line bg-raised p-1.5 pl-4 shadow-lg md:left-[calc(50%+7.5rem)]"
    >
      <span className="whitespace-nowrap text-base font-medium tabular-nums text-ink">
        {`${selectedCount} ${t(selectedCount === 1 ? "drive.selection.countOne" : "drive.selection.count")}`}
      </span>
      <span aria-hidden="true" className="mx-2 h-5 w-px shrink-0 bg-line" />
      <Button
        aria-label={t("drive.action.bulkMove")}
        leadingIcon={<FolderInput />}
        onClick={onBulkMove}
        size="sm"
        variant="ghost"
      >
        {t("drive.action.move")}
      </Button>
      {transferItems.length > 0 ? (
        <Menu
          items={transferItems}
          label={t("spaces.transfer.menu")}
          trigger={<ArrowRightLeft aria-hidden="true" />}
          triggerVariant="ghost"
        />
      ) : null}
      {downloadableCount > 0 ? (
        <Button
          aria-label={t("drive.action.bulkDownload")}
          leadingIcon={<Download />}
          onClick={onBulkDownload}
          size="sm"
          variant="ghost"
        >
          {t("drive.action.download")}
        </Button>
      ) : null}
      <Button
        aria-label={t("drive.action.bulkDelete")}
        leadingIcon={<Trash2 />}
        onClick={onBulkDelete}
        size="sm"
        variant="danger-ghost"
      >
        {t("drive.action.delete")}
      </Button>
      <IconButton icon={<X />} label={t("drive.selection.clear")} onClick={onClear} />
    </section>
  );
}
