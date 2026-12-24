import { Check, ChevronsUpDown, Clock, Plus, UsersRound } from "lucide-react";
import type { CSSProperties, KeyboardEvent, ReactNode } from "react";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { desktopBridge } from "../../api/settingsDesktop";
import type { Space } from "../../api/spaces";
import { personalSpaceId } from "../../api/spaces";
import { StatusDot } from "../../components/Badge";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { formatMessage } from "../../lib/format";
import { formatShortcut } from "../../lib/shortcuts";
import { generalShortcuts } from "../shortcuts/catalog";
import { isReadmission } from "./join/joinModel";
import { PersonAvatar } from "./PersonAvatar";
import { SpaceTile } from "./SpaceTile";
import type { SpacesData } from "./spaceModel";
import {
  attentionText,
  createBlockedText,
  endedSpaces,
  endedText,
  mountedSharedSpaces,
  mountedSpaces,
  pendingJoins,
  spaceDetail,
  spaceName,
} from "./spaceModel";
import type { SpaceFace } from "./useSpaceFaces";
import { useSpaceFaces } from "./useSpaceFaces";

export type SpaceSwitcherProps = {
  currentId: string;
  data: SpacesData;
  /** Up to three people per shared space, asked for when the menu opens. */
  loadFaces?: (spaceId: string) => Promise<SpaceFace[]>;
  onCreate: () => void;
  /** `Entendido` on an ended space. */
  onDismiss: (space: Space) => void;
  onOpenPeople: (spaceId: string) => void;
  onSelect: (spaceId: string) => void;
};

const itemSelector = '[role="menuitem"], [role="menuitemradio"]';

/** The space on screen and the way to the others, at the top of the sidebar. A labelled menu button. */
export function SpaceSwitcher({
  currentId,
  data,
  loadFaces,
  onCreate,
  onDismiss,
  onOpenPeople,
  onSelect,
}: SpaceSwitcherProps) {
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<CSSProperties>({});
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const menuId = useId();

  const spaces = mountedSpaces(data);
  const shared = mountedSharedSpaces(data);
  const ended = endedSpaces(data);
  const joins = pendingJoins(data);
  const current = shared.find((space) => space.id === currentId) ?? null;
  const name = current ? spaceName(current) : t("spaces.personal");
  const faces = useSpaceFaces(open ? shared : [], loadFaces);
  const attention = ended.length > 0 || shared.some((space) => attentionText(space) !== null);

  const close = useCallback((refocus = true) => {
    setOpen(false);
    if (refocus) triggerRef.current?.focus();
  }, []);

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    setPosition({ left: Math.max(8, rect.left), top: rect.bottom + 6 });
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const items = menuItems(menuRef.current);
    (items.find((item) => item.getAttribute("aria-checked") === "true") ?? items[0])?.focus();

    function onPointer(event: MouseEvent) {
      const target = event.target as Node;
      if (!menuRef.current?.contains(target) && !triggerRef.current?.contains(target)) close(false);
    }
    function onResize() {
      close(false);
    }
    document.addEventListener("mousedown", onPointer);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("mousedown", onPointer);
      window.removeEventListener("resize", onResize);
    };
  }, [close, open]);

  function onMenuKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const items = menuItems(menuRef.current);
    const index = items.indexOf(document.activeElement as HTMLElement);
    const targets: Record<string, number> = {
      ArrowDown: (index + 1) % items.length,
      ArrowUp: (index - 1 + items.length) % items.length,
      End: items.length - 1,
      Home: 0,
    };
    if (event.key in targets && items.length > 0) {
      event.preventDefault();
      items[targets[event.key]]?.focus();
    } else if (event.key === "Escape" || event.key === "Tab") {
      event.preventDefault();
      // The drawer of small screens also closes on Escape; one press closes one thing.
      event.stopPropagation();
      event.nativeEvent.stopImmediatePropagation();
      close();
    }
  }

  function run(action: () => void) {
    close();
    action();
  }

  const createBlocked = createBlockedText(data);

  return (
    <>
      <button
        aria-controls={open ? menuId : undefined}
        aria-expanded={open}
        aria-haspopup="menu"
        aria-label={[formatMessage("spaces.switcher.label", { name }), attention ? t("spaces.switcher.attention") : ""]
          .filter(Boolean)
          .join(". ")}
        className="focus-ring flex h-12 w-full items-center gap-2.5 rounded-md border border-line bg-raised px-2 text-left shadow-xs transition-colors duration-150 hover:bg-subtle aria-expanded:bg-subtle"
        onClick={() => setOpen((shown) => !shown)}
        ref={triggerRef}
        type="button"
      >
        <SpaceTile color={current ? (current.color ?? "") : null} name={name} />
        <span className="min-w-0 flex-1 truncate text-base font-medium text-ink">{name}</span>
        {attention ? <StatusDot className="size-2" tone="warning" /> : null}
        <ChevronsUpDown aria-hidden="true" className="size-4 shrink-0 text-ink-subtle" />
      </button>
      {open
        ? createPortal(
            <div
              aria-label={t("spaces.menu.label")}
              className="fixed z-50 max-h-[min(32rem,calc(100vh-7rem))] w-[21.5rem] max-w-[calc(100vw-1rem)] origin-top animate-pop-in overflow-y-auto rounded-lg border border-line bg-raised p-1.5 text-ink shadow-lg"
              id={menuId}
              onKeyDown={onMenuKeyDown}
              ref={menuRef}
              role="menu"
              style={position}
              tabIndex={-1}
            >
              {spaces.map((space, index) => {
                const label = spaceName(space);
                const detail = spaceDetail(space);
                const pending = attentionText(space);
                const checked = space.id === (current?.id ?? personalSpaceId);
                // A browser keeps Ctrl+1…5 for its tabs.
                const shortcut = desktopBridge() ? generalShortcuts.spaces.keys[index] : undefined;
                return (
                  <button
                    aria-checked={checked}
                    aria-keyshortcuts={shortcut?.replace("Mod", "Control")}
                    aria-label={[label, detail, pending].filter(Boolean).join(", ")}
                    className={rowClass}
                    key={space.id}
                    onClick={() => run(() => onSelect(space.id))}
                    role="menuitemradio"
                    tabIndex={-1}
                    type="button"
                  >
                    <SpaceTile color={space.kind === "personal" ? null : (space.color ?? "")} name={label} />
                    <Lines detail={pending ?? detail} title={label} />
                    {pending ? <StatusDot className="size-2" tone="warning" /> : null}
                    <Faces faces={faces[space.id] ?? []} />
                    {checked ? (
                      <Check aria-hidden="true" className="size-4 shrink-0 text-accent-ink" />
                    ) : shortcut ? (
                      <span aria-hidden="true" className="shrink-0 font-mono text-2xs text-ink-subtle">
                        {formatShortcut(shortcut)}
                      </span>
                    ) : null}
                  </button>
                );
              })}
              {joins.map((join) => (
                // Says where the request is; there is nothing to open until someone lets them in.
                <button
                  aria-disabled="true"
                  className={cx(rowClass, "cursor-default text-ink-muted")}
                  key={join.id}
                  role="menuitem"
                  tabIndex={-1}
                  type="button"
                >
                  <SpaceTile className="opacity-60" color={join.space.color ?? ""} name={join.space.name} />
                  <span className="min-w-0 flex-1 truncate text-base">
                    {formatMessage(isReadmission(join) ? "spaces.join.readmission" : "spaces.join.pending", {
                      name: join.space.name,
                    })}
                  </span>
                  <Clock aria-hidden="true" className="size-4 shrink-0 text-ink-subtle" />
                </button>
              ))}
              {ended.map((space) => (
                <button
                  aria-label={`${endedText(space)}. ${t("spaces.ended.dismiss")}`}
                  className={rowClass}
                  key={space.id}
                  onClick={() => run(() => onDismiss(space))}
                  role="menuitem"
                  tabIndex={-1}
                  type="button"
                >
                  <StatusDot className="mx-3 size-2" tone="warning" />
                  <span className="min-w-0 flex-1 text-sm text-ink">{endedText(space)}</span>
                  <span className="shrink-0 text-sm font-medium text-accent-ink">{t("spaces.ended.dismiss")}</span>
                </button>
              ))}
              <hr className="-mx-1.5 my-1.5 h-px border-0 bg-line" />
              {current ? (
                <ActionRow
                  icon={<UsersRound />}
                  label={t("spaces.menu.people")}
                  onClick={() => run(() => onOpenPeople(current.id))}
                />
              ) : null}
              <ActionRow
                detail={createBlocked}
                icon={<Plus />}
                label={t("spaces.menu.create")}
                onClick={() => run(onCreate)}
              />
            </div>,
            document.body,
          )
        : null}
    </>
  );
}

const rowClass =
  "flex min-h-11 w-full items-center gap-2.5 rounded-sm px-2 py-1.5 text-left outline-none transition-colors duration-100 hover:bg-hover focus-visible:bg-hover";

function Lines({ detail, title }: { detail: string; title: string }) {
  return (
    <span className="grid min-w-0 flex-1 leading-tight">
      <span className="truncate text-base font-medium text-ink">{title}</span>
      <span className="truncate text-xs text-ink-muted">{detail}</span>
    </span>
  );
}

function Faces({ faces }: { faces: SpaceFace[] }) {
  if (faces.length === 0) return null;
  return (
    <span aria-hidden="true" className="flex shrink-0 -space-x-1.5">
      {faces.map((face) => (
        <PersonAvatar className="ring-2 ring-raised" key={face.id} name={face.name} size="xs" src={face.src} />
      ))}
    </span>
  );
}

/** A blocked action stays reachable, so the reason is read with it. */
function ActionRow({
  detail = null,
  icon,
  label,
  onClick,
}: {
  detail?: string | null;
  icon: ReactNode;
  label: string;
  onClick: () => void;
}) {
  return (
    <button
      aria-disabled={detail ? true : undefined}
      className={cx(rowClass, "min-h-9 [&_svg]:size-4 [&_svg]:shrink-0", detail && "cursor-default text-ink-muted")}
      onClick={detail ? undefined : onClick}
      role="menuitem"
      tabIndex={-1}
      type="button"
    >
      <span aria-hidden="true" className="grid w-8 shrink-0 place-items-center text-ink-muted">
        {icon}
      </span>
      <span className="grid min-w-0 flex-1">
        <span className="text-base">{label}</span>
        {detail ? <span className="text-xs text-ink-muted">{detail}</span> : null}
      </span>
    </button>
  );
}

function menuItems(menu: HTMLElement | null): HTMLElement[] {
  return Array.from(menu?.querySelectorAll<HTMLElement>(itemSelector) ?? []);
}
