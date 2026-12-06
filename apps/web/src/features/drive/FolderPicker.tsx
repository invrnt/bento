import { ChevronRight, RotateCw } from "lucide-react";
import type { KeyboardEvent } from "react";
import { useEffect, useRef, useState } from "react";

import type { DriveApi, DriveFolder } from "../../api/drive";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Spinner } from "../../components/Spinner";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { FolderGlyph } from "./FolderTree";
import { folderIdFromKey, folderKey, rootKey, useFolderChildren } from "./useFolderChildren";

export type FolderPickerTarget = { id: string | null; name: string; path: string[] };

type FolderPickerProps = {
  api: DriveApi;
  /** Folders being moved: shown but not selectable, and their subfolders stay hidden. */
  disabledIds: ReadonlySet<string>;
  /** Folders opened at first so the current location is in view (ancestors of the open folder). */
  initialOpenIds: readonly string[];
  label: string;
  onChange: (target: FolderPickerTarget) => void;
  /** Double click or Enter on an already selected folder. */
  onConfirm?: () => void;
  selectedId: string | null | undefined;
};

type VisibleNode = {
  depth: number;
  disabled: boolean;
  expandable: boolean;
  expanded: boolean;
  folder: DriveFolder | null;
  key: string;
  label: string;
  loading: boolean;
  parentKey: string | null;
  path: string[];
};

/** A keyboard-navigable folder tree (ARIA tree with roving focus) for choosing a destination. */
export function FolderPicker({
  api,
  disabledIds,
  initialOpenIds,
  label,
  onChange,
  onConfirm,
  selectedId,
}: FolderPickerProps) {
  const { children, failed, load, loading } = useFolderChildren(api);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set([rootKey, ...initialOpenIds]));
  const [focusedKey, setFocusedKey] = useState<string>(() => initialOpenIds.at(-1) ?? rootKey);
  const treeRef = useRef<HTMLDivElement | null>(null);
  const focusWithinRef = useRef(false);

  // biome-ignore lint/correctness/useExhaustiveDependencies: loads the initially open folders once per api
  useEffect(() => {
    for (const key of expanded) {
      void load(folderIdFromKey(key));
    }
  }, [api]);

  const nodes = visibleNodes({ children, disabledIds, expanded, loading });
  const selectedKey = selectedId === undefined ? null : folderKey(selectedId);
  const activeKey = nodes.some((node) => node.key === focusedKey) ? focusedKey : (nodes[0]?.key ?? rootKey);

  useEffect(() => {
    if (focusWithinRef.current) {
      const items = treeRef.current?.querySelectorAll<HTMLElement>("[data-key]") ?? [];
      Array.from(items)
        .find((item) => item.dataset.key === activeKey)
        ?.focus();
    }
  }, [activeKey]);

  function setOpen(node: VisibleNode, open: boolean) {
    if (!node.expandable || open === node.expanded) {
      return;
    }
    setExpanded((current) => {
      const next = new Set(current);
      if (open) {
        next.add(node.key);
      } else {
        next.delete(node.key);
      }
      return next;
    });
    if (open && !children[node.key] && !loading.has(node.key)) {
      void load(folderIdFromKey(node.key));
    }
  }

  function select(node: VisibleNode) {
    setFocusedKey(node.key);
    if (!node.disabled) {
      onChange({ id: node.folder?.id ?? null, name: node.label, path: node.path });
    }
  }

  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const index = nodes.findIndex((node) => node.key === activeKey);
    const node = nodes[index];
    if (!node) {
      return;
    }
    const moveTo = (next: VisibleNode | undefined) => {
      if (next) {
        event.preventDefault();
        setFocusedKey(next.key);
      }
    };

    switch (event.key) {
      case "ArrowDown":
        moveTo(nodes[index + 1]);
        break;
      case "ArrowUp":
        moveTo(nodes[index - 1]);
        break;
      case "Home":
        moveTo(nodes[0]);
        break;
      case "End":
        moveTo(nodes.at(-1));
        break;
      case "ArrowRight":
        event.preventDefault();
        if (node.expandable && !node.expanded) {
          setOpen(node, true);
        } else if (node.expanded) {
          moveTo(nodes[index + 1]?.parentKey === node.key ? nodes[index + 1] : undefined);
        }
        break;
      case "ArrowLeft":
        event.preventDefault();
        if (node.expanded) {
          setOpen(node, false);
        } else {
          moveTo(nodes.find((candidate) => candidate.key === node.parentKey));
        }
        break;
      case "Enter":
      case " ":
        event.preventDefault();
        if (event.key === "Enter" && node.key === selectedKey && onConfirm) {
          onConfirm();
        } else {
          select(node);
        }
        break;
    }
  }

  const failedKeys = Array.from(failed);

  return (
    <div className="grid gap-2">
      <div
        aria-label={label}
        className="max-h-80 min-h-40 overflow-auto rounded-md border border-line bg-subtle p-1"
        onBlur={(event) => {
          focusWithinRef.current = event.currentTarget.contains(event.relatedTarget as Node | null);
        }}
        onFocus={() => {
          focusWithinRef.current = true;
        }}
        onKeyDown={onKeyDown}
        ref={treeRef}
        role="tree"
      >
        {nodes.map((node) => {
          const isSelected = node.key === selectedKey;

          return (
            // biome-ignore lint/a11y/useKeyWithClickEvents: the tree's onKeyDown handles the keyboard (roving focus)
            <div
              aria-disabled={node.disabled || undefined}
              aria-expanded={node.expandable ? node.expanded : undefined}
              aria-level={node.depth + 1}
              aria-selected={isSelected}
              className={cx(
                "focus-ring flex h-8 min-w-0 cursor-default select-none items-center gap-0.5 rounded-sm pr-2 text-base",
                node.disabled
                  ? "text-ink-subtle opacity-60"
                  : isSelected
                    ? "bg-accent-soft font-medium text-ink ring-1 ring-inset ring-accent"
                    : "text-ink-muted hover:bg-hover hover:text-ink",
              )}
              data-key={node.key}
              key={node.key}
              onClick={() => select(node)}
              onDoubleClick={() => {
                if (!node.disabled) {
                  select(node);
                  onConfirm?.();
                }
              }}
              role="treeitem"
              style={{ paddingLeft: `${Math.min(node.depth, 10) * 14 + 2}px` }}
              tabIndex={node.key === activeKey ? 0 : -1}
            >
              <span
                aria-hidden="true"
                className={cx(
                  "grid size-6 shrink-0 place-items-center rounded-xs text-ink-subtle",
                  node.expandable ? "hover:bg-hover hover:text-ink" : "invisible",
                )}
                onClick={(event) => {
                  event.stopPropagation();
                  setFocusedKey(node.key);
                  setOpen(node, !node.expanded);
                }}
              >
                <ChevronRight
                  className={cx("size-3.5 transition-transform duration-150", node.expanded ? "rotate-90" : undefined)}
                />
              </span>
              <span className="flex min-w-0 flex-1 items-center gap-2 px-1">
                <FolderGlyph open={node.expanded} root={node.folder === null} />
                <span className="truncate">{node.label}</span>
                {node.loading ? <Spinner className="ml-auto size-3 border-[1.5px] text-ink-subtle" /> : null}
              </span>
            </div>
          );
        })}
      </div>
      {failedKeys.length > 0 ? (
        <Callout
          action={
            <Button
              leadingIcon={<RotateCw />}
              onClick={() => {
                for (const key of failedKeys) {
                  void load(folderIdFromKey(key));
                }
              }}
              size="sm"
              variant="ghost"
            >
              {t("drive.tree.retry")}
            </Button>
          }
          role="alert"
          tone="danger"
        >
          {t("drive.picker.loadFailed")}
        </Callout>
      ) : null}
    </div>
  );
}

function visibleNodes({
  children,
  disabledIds,
  expanded,
  loading,
}: {
  children: Record<string, DriveFolder[]>;
  disabledIds: ReadonlySet<string>;
  expanded: Set<string>;
  loading: Set<string>;
}): VisibleNode[] {
  const nodes: VisibleNode[] = [];

  function visit(folder: DriveFolder | null, depth: number, parentKey: string | null, ancestors: string[]) {
    const key = folderKey(folder?.id ?? null);
    const disabled = folder !== null && disabledIds.has(folder.id);
    const known = children[key];
    const expandable = !disabled && (known === undefined || known.length > 0);
    const isExpanded = expandable && expanded.has(key);
    const path = folder ? [...ancestors, folder.id] : [];
    nodes.push({
      depth,
      disabled,
      expandable,
      expanded: isExpanded,
      folder,
      key,
      label: folder?.name ?? t("drive.root"),
      loading: loading.has(key),
      parentKey,
      path,
    });
    if (isExpanded) {
      for (const child of known ?? []) {
        if (!path.includes(child.id)) {
          visit(child, depth + 1, key, path);
        }
      }
    }
  }

  visit(null, 0, null, []);
  return nodes;
}
