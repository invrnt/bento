import type { MouseEvent, ReactNode } from "react";
import { useRef } from "react";

import type { MenuItem } from "./Menu";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuLabel,
  ContextMenuSeparator,
  ContextMenuShortcut,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger,
  ContextMenuTrigger,
} from "./ui/context-menu";

export type ActionContextMenuProps = {
  children: ReactNode;
  /** When true the browser's own menu shows instead (e.g. inside text inputs). */
  disabled?: boolean;
  /** Optional non-interactive title at the top, e.g. "3 elementos seleccionados". */
  heading?: string;
  /** A function is evaluated only while the menu is open, so it can read the latest selection. */
  items: MenuItem[] | (() => MenuItem[]);
  label: string;
  onOpenChange?: (open: boolean) => void;
};

/**
 * Right-click (or the context-menu key / Shift+F10) version of a surface's `Menu` entries. Nested menus work: the
 * innermost trigger wins, because Radix ignores a contextmenu event that an inner trigger already handled.
 */
export function ActionContextMenu({ children, disabled, heading, items, label, onOpenChange }: ActionContextMenuProps) {
  const triggerRef = useRef<HTMLElement | null>(null);
  const chosenRef = useRef(false);
  const openedOnRef = useRef<HTMLElement | null>(null);

  function origin(): HTMLElement | null {
    return openedOnRef.current?.isConnected ? openedOnRef.current : focusTarget(triggerRef.current);
  }

  // After a choice the action owns focus (a dialog it opened keeps it); if it left focus nowhere, go back to what was
  // right-clicked. Escape and outside clicks keep Radix's default.
  function onCloseAutoFocus(event: Event) {
    if (!chosenRef.current) {
      return;
    }
    chosenRef.current = false;
    event.preventDefault();
    window.requestAnimationFrame(() => {
      const active = document.activeElement;
      if (!active || active === document.body) {
        origin()?.focus();
      }
    });
  }

  return (
    // Non-modal: a modal menu traps focus while it closes and would pull it out of a dialog its action just opened.
    <ContextMenu modal={false} onOpenChange={onOpenChange}>
      <ContextMenuTrigger
        asChild
        disabled={disabled}
        onContextMenuCapture={(event) => {
          openedOnRef.current = focusableAt(event.target, event.currentTarget);
          anchorKeyboardContextMenu(event);
        }}
        ref={triggerRef}
      >
        {children}
      </ContextMenuTrigger>
      <ContextMenuContent aria-label={label} collisionPadding={8} onCloseAutoFocus={onCloseAutoFocus}>
        <ActionContextMenuBody
          heading={heading}
          items={items}
          onChoose={() => {
            chosenRef.current = true;
            // The menu goes away with its items: a dialog the action opens gives the focus back to where it is now.
            origin()?.focus({ preventScroll: true });
          }}
        />
      </ContextMenuContent>
    </ContextMenu>
  );
}

function ActionContextMenuBody({
  heading,
  items,
  onChoose,
}: Pick<ActionContextMenuProps, "heading" | "items"> & { onChoose: () => void }) {
  const resolved = typeof items === "function" ? items() : items;
  return (
    <>
      {heading ? (
        <>
          <ContextMenuLabel className="max-w-72 truncate">{heading}</ContextMenuLabel>
          <ContextMenuSeparator />
        </>
      ) : null}
      <ContextMenuItems items={resolved} onChoose={onChoose} />
    </>
  );
}

function ContextMenuItems({ items, onChoose }: { items: MenuItem[]; onChoose: () => void }) {
  return items.map((item, index) => (
    <div className="contents" key={item.id}>
      {item.separatorBefore && index > 0 ? <ContextMenuSeparator /> : null}
      {item.items ? (
        <ContextMenuSub>
          <ContextMenuSubTrigger disabled={item.disabled}>
            {item.icon}
            <span className="truncate">{item.label}</span>
          </ContextMenuSubTrigger>
          <ContextMenuSubContent className="max-w-72" collisionPadding={8}>
            <ContextMenuItems items={item.items} onChoose={onChoose} />
          </ContextMenuSubContent>
        </ContextMenuSub>
      ) : (
        <ContextMenuItem
          disabled={item.disabled}
          onSelect={() => {
            onChoose();
            item.onSelect?.();
          }}
          variant={item.tone === "danger" ? "destructive" : "default"}
        >
          {item.icon}
          <span className="truncate">{item.label}</span>
          {item.shortcut ? (
            <ContextMenuShortcut aria-hidden="true" className="pl-3">
              {item.shortcut}
            </ContextMenuShortcut>
          ) : null}
        </ContextMenuItem>
      )}
    </div>
  ));
}

const focusableSelector = 'button:not(:disabled), a[href], input:not(:disabled), [tabindex]:not([tabindex="-1"])';

function focusTarget(element: HTMLElement | null): HTMLElement | null {
  if (!element?.isConnected) {
    return null;
  }
  return element.matches(focusableSelector) ? element : element.querySelector<HTMLElement>(focusableSelector);
}

/** The control that was right-clicked inside `root`. */
function focusableAt(target: EventTarget, root: HTMLElement): HTMLElement | null {
  const control = target instanceof Element ? target.closest<HTMLElement>(focusableSelector) : null;
  return control && root.contains(control) ? control : null;
}

/**
 * The context-menu key and Shift+F10 fire `contextmenu` at (0, 0). Re-dispatch it at the focused element so the menu
 * opens next to what the keyboard user is on instead of the window corner.
 */
function anchorKeyboardContextMenu(event: MouseEvent<HTMLElement>) {
  if (event.clientX !== 0 || event.clientY !== 0) {
    return;
  }
  const target = event.target instanceof HTMLElement ? event.target : event.currentTarget;
  const rect = target.getBoundingClientRect();
  if (rect.width === 0 && rect.height === 0) {
    return;
  }
  event.preventDefault();
  event.stopPropagation();
  target.dispatchEvent(
    new window.MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      clientX: Math.round(rect.left + Math.min(24, rect.width / 2)),
      clientY: Math.round(rect.top + Math.min(rect.height, 32)),
    }),
  );
}
