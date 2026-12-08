import type { KeyboardEvent, SyntheticEvent } from "react";
import { useId, useLayoutEffect, useRef, useState } from "react";

import { Kbd } from "../../../components/Kbd";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";

/** In-place name editor for grid cards and details rows. Contract: docs/design/drive-explorer.md. */
export type InlineRenameProps = {
  className?: string;
  /** Files select the name without the extension; folders select everything. */
  kind: "asset" | "folder";
  /** Accessible label, e.g. "Nuevo nombre de factura.pdf". */
  label: string;
  onCancel: () => void;
  /** Called with the trimmed new name; an empty or unchanged name calls `onCancel` instead. */
  onSubmit: (name: string) => void;
  value: string;
};

/** End of the part of `name` selected on open: before the last dot for files (not a leading dot), else everything. */
export function renameSelectionEnd(name: string, kind: InlineRenameProps["kind"]): number {
  if (kind === "folder") {
    return name.length;
  }
  const dot = name.lastIndexOf(".");
  return dot > 0 ? dot : name.length;
}

// Kbd on the dark tooltip: `!` wins over Kbd's own surface classes.
const hintKey = "border-ink-inverse/20! bg-ink-inverse/10! text-ink-inverse! shadow-none!";

/** Keeps clicks, presses and drags inside the editor from reaching the card (open, select, drag, marquee). */
function stop(event: SyntheticEvent) {
  event.stopPropagation();
}

export function InlineRename({ className, kind, label, onCancel, onSubmit, value }: InlineRenameProps) {
  const inputRef = useRef<HTMLInputElement>(null);
  const doneRef = useRef(false);
  const [draft, setDraft] = useState(value);
  const hintId = useId();

  // Only on mount: the selection is the opening state, later edits belong to the user.
  // biome-ignore lint/correctness/useExhaustiveDependencies: run once when the editor opens
  useLayoutEffect(() => {
    const input = inputRef.current;
    if (!input) {
      return;
    }
    input.focus({ preventScroll: true });
    input.setSelectionRange(0, renameSelectionEnd(input.value, kind));
  }, []);

  function finish(commit: boolean) {
    if (doneRef.current) {
      return;
    }
    doneRef.current = true;
    const name = draft.trim();
    if (!commit || !name || name === value) {
      onCancel();
      return;
    }
    onSubmit(name);
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    event.stopPropagation();
    if (event.nativeEvent.isComposing) {
      return;
    }
    if (event.key === "Enter") {
      event.preventDefault();
      finish(true);
    } else if (event.key === "Escape") {
      event.preventDefault();
      finish(false);
    }
  }

  return (
    <span className={cx("relative flex min-w-0 flex-1", className)}>
      <input
        aria-describedby={hintId}
        aria-label={label}
        autoCapitalize="off"
        autoComplete="off"
        className={cx(
          "h-7 w-full min-w-0 rounded-sm border border-accent bg-raised px-2 text-sm font-medium text-ink shadow-xs",
          "outline-none ring-3 ring-focus/20 selection:bg-accent/45 focus:ring-focus/25",
        )}
        draggable={false}
        enterKeyHint="done"
        onBlur={() => finish(true)}
        onChange={(event) => setDraft(event.currentTarget.value)}
        onClick={stop}
        onContextMenu={stop}
        onDoubleClick={stop}
        onDragStart={(event) => {
          event.preventDefault();
          event.stopPropagation();
        }}
        onKeyDown={onKeyDown}
        onKeyUp={stop}
        onMouseDown={stop}
        onPointerDown={stop}
        ref={inputRef}
        spellCheck={false}
        type="text"
        value={draft}
      />
      <span
        className="pointer-events-none absolute left-0 top-full z-20 mt-1.5 inline-flex items-center gap-1.5 whitespace-nowrap rounded-xs bg-tooltip px-2 py-1 text-xs font-medium text-ink-inverse shadow-md"
        id={hintId}
      >
        <Kbd className={hintKey}>{t("drive.rename.enterKey")}</Kbd>
        {t("drive.rename.save")}
        <span aria-hidden="true" className="opacity-60">
          ·
        </span>
        <Kbd className={hintKey}>{t("drive.rename.escapeKey")}</Kbd>
        {t("drive.rename.cancel")}
      </span>
    </span>
  );
}
