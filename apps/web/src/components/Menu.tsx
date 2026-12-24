import type { CSSProperties, KeyboardEvent, ReactNode } from "react";
import { Fragment, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";

import { cx } from "../lib/cx";

export type MenuItem = {
  disabled?: boolean;
  icon?: ReactNode;
  id: string;
  /** Submenu entries. In the context menu they open as a flyout; in the dropdown they list under a heading. */
  items?: MenuItem[];
  label: string;
  /** Ignored when `items` is set. */
  onSelect?: () => void;
  separatorBefore?: boolean;
  /** Keyboard hint shown at the end of the row (display only, e.g. "F2"). */
  shortcut?: string;
  tone?: "default" | "danger";
};

/** Flattens submenus for surfaces that cannot nest (the dropdown `Menu`). */
function flattenItems(items: MenuItem[]): Array<MenuItem & { heading?: boolean; nested?: boolean }> {
  return items.flatMap((item) =>
    item.items
      ? [
          { ...item, heading: true },
          ...item.items.map((child, index) => ({
            ...child,
            id: `${item.id}/${child.id}`,
            nested: true,
            separatorBefore: index > 0 && child.separatorBefore,
          })),
        ]
      : [item],
  );
}

export type MenuProps = {
  align?: "start" | "end";
  items: MenuItem[];
  label: string;
  trigger: ReactNode;
  triggerClassName?: string;
  triggerVariant?: "secondary" | "ghost";
};

const triggerVariants = {
  ghost:
    "border-transparent bg-transparent text-ink-muted hover:bg-hover hover:text-ink aria-expanded:bg-pressed aria-expanded:text-ink",
  secondary:
    "border-line bg-raised px-2.5 text-ink shadow-xs hover:bg-subtle aria-expanded:bg-subtle dark:border-ink-subtle/50 dark:hover:border-ink-subtle",
};

const itemSelector = 'button[role="menuitem"]:not(:disabled)';

export function Menu({
  align = "end",
  items,
  label,
  trigger,
  triggerClassName,
  triggerVariant = "secondary",
}: MenuProps) {
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<CSSProperties>({});
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const closeMenu = useCallback(() => {
    setOpen(false);
    triggerRef.current?.focus();
  }, []);

  const rows = flattenItems(items);
  const rowCount = rows.length;

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) {
      return;
    }

    const rect = triggerRef.current.getBoundingClientRect();
    const estimatedHeight = Math.min(rowCount * 36 + 12, 384);
    const openUp = window.innerHeight - rect.bottom < estimatedHeight + 12 && rect.top > estimatedHeight + 12;
    setPosition({
      ...(openUp ? { bottom: window.innerHeight - rect.top + 6 } : { top: rect.bottom + 6 }),
      ...(align === "end" ? { right: Math.max(8, window.innerWidth - rect.right) } : { left: Math.max(8, rect.left) }),
    });
  }, [align, rowCount, open]);

  useEffect(() => {
    if (!open) {
      return;
    }

    menuRef.current?.querySelector<HTMLButtonElement>(itemSelector)?.focus();

    function onDocumentPointer(event: MouseEvent) {
      const target = event.target as Node;
      if (!menuRef.current?.contains(target) && !triggerRef.current?.contains(target)) {
        setOpen(false);
      }
    }

    function onDocumentKeyDown(event: globalThis.KeyboardEvent) {
      if (event.key === "Escape") {
        event.preventDefault();
        closeMenu();
      }
    }

    function onViewportChange(event: Event) {
      if (!menuRef.current?.contains(event.target as Node)) {
        setOpen(false);
      }
    }

    document.addEventListener("mousedown", onDocumentPointer);
    document.addEventListener("keydown", onDocumentKeyDown);
    window.addEventListener("resize", onViewportChange);
    window.addEventListener("scroll", onViewportChange, true);

    return () => {
      document.removeEventListener("mousedown", onDocumentPointer);
      document.removeEventListener("keydown", onDocumentKeyDown);
      window.removeEventListener("resize", onViewportChange);
      window.removeEventListener("scroll", onViewportChange, true);
    };
  }, [closeMenu, open]);

  function onMenuKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const elements = Array.from(menuRef.current?.querySelectorAll<HTMLButtonElement>(itemSelector) ?? []);
    const index = elements.indexOf(document.activeElement as HTMLButtonElement);
    const targets: Record<string, number> = {
      ArrowDown: (index + 1) % elements.length,
      ArrowUp: (index - 1 + elements.length) % elements.length,
      End: elements.length - 1,
      Home: 0,
    };

    if (event.key in targets && elements.length > 0) {
      event.preventDefault();
      elements[targets[event.key]]?.focus();
    } else if (event.key === "Tab") {
      event.preventDefault();
      closeMenu();
    }
  }

  return (
    <div className="relative inline-flex">
      <button
        aria-expanded={open}
        aria-haspopup="menu"
        aria-label={label}
        className={cx(
          "focus-ring inline-flex h-8 min-w-8 items-center justify-center gap-1.5 rounded-sm border text-base font-medium transition-colors duration-150 [&_svg]:size-4",
          triggerVariants[triggerVariant],
          triggerClassName,
        )}
        onClick={() => setOpen((current) => !current)}
        ref={triggerRef}
        type="button"
      >
        {trigger}
      </button>
      {open
        ? createPortal(
            <div
              aria-label={label}
              className="fixed z-50 max-h-[min(24rem,calc(100vh-1rem))] min-w-52 max-w-72 origin-top animate-pop-in overflow-y-auto rounded-lg border border-line bg-raised p-1.5 text-ink shadow-lg"
              onKeyDown={onMenuKeyDown}
              ref={menuRef}
              role="menu"
              style={position}
            >
              {rows.map((item, index) => (
                <Fragment key={item.id}>
                  {item.separatorBefore && index > 0 ? <hr className="-mx-1.5 my-1.5 h-px border-0 bg-line" /> : null}
                  {item.heading ? (
                    <div
                      className="flex h-8 items-center gap-2.5 px-2.5 text-xs font-medium text-ink-muted [&_svg]:size-4 [&_svg]:shrink-0"
                      role="presentation"
                    >
                      {item.icon ? (
                        <span aria-hidden="true" className="contents">
                          {item.icon}
                        </span>
                      ) : null}
                      <span className="truncate">{item.label}</span>
                    </div>
                  ) : (
                    <button
                      className={cx(
                        "flex h-9 w-full items-center gap-2.5 rounded-sm px-2.5 text-left text-base outline-none transition-colors duration-100 disabled:pointer-events-none disabled:opacity-45 [&_svg]:size-4 [&_svg]:shrink-0",
                        item.nested && "pl-8",
                        item.tone === "danger"
                          ? "text-danger-ink hover:bg-danger-soft focus-visible:bg-danger-soft"
                          : "hover:bg-hover focus-visible:bg-hover [&_svg]:text-ink-muted",
                      )}
                      disabled={item.disabled}
                      onClick={() => {
                        item.onSelect?.();
                        closeMenu();
                      }}
                      role="menuitem"
                      tabIndex={-1}
                      type="button"
                    >
                      {item.icon ? (
                        <span aria-hidden="true" className="contents">
                          {item.icon}
                        </span>
                      ) : null}
                      <span className="truncate">{item.label}</span>
                      {item.shortcut ? (
                        <span aria-hidden="true" className="ml-auto pl-3 font-mono text-2xs text-ink-subtle">
                          {item.shortcut}
                        </span>
                      ) : null}
                    </button>
                  )}
                </Fragment>
              ))}
            </div>,
            document.body,
          )
        : null}
    </div>
  );
}
