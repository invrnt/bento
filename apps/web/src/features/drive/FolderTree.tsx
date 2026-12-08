import { ChevronRight, Folder, FolderOpen, HardDrive, RotateCw, Upload } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import type { DriveApi, DriveBreadcrumb, DriveFolder } from "../../api/drive";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import type { MenuItem } from "../../components/Menu";
import { Spinner } from "../../components/Spinner";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import type { DriveDragItem } from "./dragMove";
import { endDriveDrag, startDriveDrag, useFolderDropTarget } from "./dragMove";
import { folderIdFromKey, folderKey, rootKey, useFolderChildren } from "./useFolderChildren";

type FolderTreeProps = {
  api: DriveApi;
  breadcrumbs: DriveBreadcrumb[];
  currentFolderId: string | null;
  /** Hosted by the navigation pane: no own `<aside>`, border, title, scroll area or footer. */
  embedded?: boolean;
  /** Right-click menu entries for a tree row; `id` null is Root. Without it the rows have no context menu. */
  folderMenu?: (folder: { id: string | null; name: string }) => MenuItem[];
  /** Drag and drop: moves the dragged entries into `target`. */
  onMoveItems: (items: DriveDragItem[], target: { id: string | null; name: string }) => void;
  onNavigate: (folderId: string | null) => void;
  reloadKey: number;
};

export function FolderTree({
  api,
  breadcrumbs,
  currentFolderId,
  embedded = false,
  folderMenu,
  onMoveItems,
  onNavigate,
  reloadKey,
}: FolderTreeProps) {
  const { children, failed, load: loadChildren, loading, resetFailed } = useFolderChildren(api);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set([rootKey]));
  const expandedRef = useRef(expanded);
  expandedRef.current = expanded;

  // The listing re-fetches while files process; only a different path should refresh the tree.
  const ancestorPath = breadcrumbs
    .map((item) => item.folder_id)
    .filter((id): id is string => id !== null)
    .join("/");

  // biome-ignore lint/correctness/useExhaustiveDependencies: api, ancestorPath and reloadKey trigger the refresh; loadChildren is recreated each render and must read the current api
  useEffect(() => {
    const ancestorIds = ancestorPath ? ancestorPath.split("/") : [];
    // Keep what the person opened (a drop or a navigation must not collapse the tree) and refresh all of it.
    const openKeys = new Set([...expandedRef.current, rootKey, ...ancestorIds]);
    setExpanded(openKeys);
    resetFailed();
    void Promise.all(Array.from(openKeys, (key) => loadChildren(folderIdFromKey(key))));
  }, [api, ancestorPath, reloadKey]);

  function toggle(folderId: string | null) {
    const key = folderKey(folderId);
    const isOpen = expanded.has(key);
    setExpanded((current) => {
      const next = new Set(current);
      if (isOpen) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
    if (!isOpen && !children[key] && !loading.has(key)) {
      void loadChildren(folderId);
    }
  }

  const rootNode = (
    <FolderNode
      ancestorIds={new Set()}
      childrenByParent={children}
      currentFolderId={currentFolderId}
      depth={0}
      expanded={expanded}
      failed={failed}
      folder={null}
      folderMenu={folderMenu}
      label={t("drive.root")}
      loading={loading}
      onLoad={loadChildren}
      onMoveItems={onMoveItems}
      onNavigate={onNavigate}
      onToggle={toggle}
    />
  );

  if (embedded) {
    return (
      <div aria-label={t("drive.tree.label")} role="tree">
        {rootNode}
      </div>
    );
  }

  return (
    <aside
      aria-label={t("drive.tree.label")}
      className="hidden w-60 shrink-0 flex-col overflow-hidden rounded-lg border border-line bg-subtle lg:flex"
    >
      <h2 className="flex h-11 shrink-0 items-center px-4 text-xs font-medium text-ink-subtle">
        {t("drive.tree.title")}
      </h2>
      <div className="relative min-h-0 flex-1">
        <div className="absolute inset-0 overflow-auto px-2 pb-2" role="tree">
          {rootNode}
        </div>
      </div>
      <p className="flex shrink-0 gap-2 border-t border-line px-4 py-3 text-xs text-ink-subtle">
        <Upload aria-hidden="true" className="mt-px size-3.5 shrink-0" />
        <span>{t("drive.upload.dropHint")}</span>
      </p>
    </aside>
  );
}

type FolderNodeProps = {
  ancestorIds: Set<string>;
  childrenByParent: Record<string, DriveFolder[]>;
  currentFolderId: string | null;
  depth: number;
  expanded: Set<string>;
  failed: Set<string>;
  folder: DriveFolder | null;
  folderMenu: FolderTreeProps["folderMenu"];
  label: string;
  loading: Set<string>;
  onLoad: (folderId: string | null) => Promise<void>;
  onMoveItems: FolderTreeProps["onMoveItems"];
  onNavigate: (folderId: string | null) => void;
  onToggle: (folderId: string | null) => void;
};

function FolderNode(props: FolderNodeProps) {
  const {
    ancestorIds,
    childrenByParent,
    currentFolderId,
    depth,
    expanded,
    failed,
    folder,
    folderMenu,
    label,
    loading,
    onLoad,
    onMoveItems,
    onNavigate,
    onToggle,
  } = props;
  const folderId = folder?.id ?? null;
  const key = folderKey(folderId);
  const isExpanded = expanded.has(key);
  const isCurrent = folderId === currentFolderId;
  const childFolders = childrenByParent[key];
  const isLoading = loading.has(key);
  const hasKnownChildren = Boolean(childFolders?.length);
  const indent = Math.min(depth, 8) * 14;
  const drop = useFolderDropTarget({
    onDrop: (items) => onMoveItems(items, { id: folderId, name: label }),
    onSpringOpen: isExpanded ? undefined : () => onToggle(folderId),
    targetId: folderId,
    targetPath: folderId ? [...ancestorIds, folderId] : [],
  });

  const row = (
    // biome-ignore lint/a11y/noStaticElementInteractions: pointer drag and drop; the item menu's "Mover" is the keyboard path
    <div
      {...drop.props}
      className={cx(
        "flex h-8 min-w-0 items-center gap-0.5 rounded-sm pr-1 transition-[background-color,color,box-shadow] duration-150",
        drop.over
          ? "bg-accent-soft text-ink ring-2 ring-inset ring-accent"
          : isCurrent
            ? "bg-raised text-ink shadow-xs ring-1 ring-line"
            : "text-ink-muted hover:bg-hover hover:text-ink data-[state=open]:bg-hover data-[state=open]:text-ink",
      )}
      data-drop-target={drop.over ? "" : undefined}
      draggable={folder !== null}
      onDragEnd={endDriveDrag}
      onDragStart={
        folder
          ? (event) => {
              event.stopPropagation();
              startDriveDrag(event, [{ id: folder.id, kind: "folder", name: folder.name, parentId: folder.parent_id }]);
            }
          : undefined
      }
      style={{ paddingLeft: `${indent + 2}px` }}
    >
      <button
        aria-label={`${isExpanded ? t("drive.tree.collapse") : t("drive.tree.expand")} ${label}`}
        className="focus-ring grid size-6 shrink-0 place-items-center rounded-xs text-ink-subtle hover:bg-hover hover:text-ink"
        onClick={() => onToggle(folderId)}
        type="button"
      >
        <ChevronRight
          aria-hidden="true"
          className={cx("size-3.5 transition-transform duration-150", isExpanded ? "rotate-90" : undefined)}
        />
      </button>
      <button
        className="focus-ring flex h-7 min-w-0 flex-1 items-center gap-2 rounded-xs px-1 text-left text-base font-medium"
        onClick={() => onNavigate(folderId)}
        type="button"
      >
        <FolderGlyph open={isExpanded} root={folderId === null} />
        <span className="truncate">{label}</span>
        {isLoading ? <Spinner className="ml-auto size-3 border-[1.5px] text-ink-subtle" /> : null}
      </button>
    </div>
  );

  return (
    // biome-ignore lint/a11y/useFocusableInteractive: focus is managed by the grid/tree roving tabindex on a descendant or the container
    <div aria-expanded={isExpanded} aria-selected={isCurrent} role="treeitem">
      {folderMenu ? (
        <ActionContextMenu
          items={() => folderMenu({ id: folderId, name: label })}
          label={`${t("drive.action.menu")} ${label}`}
        >
          {row}
        </ActionContextMenu>
      ) : (
        row
      )}
      {isExpanded ? (
        // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
        <div role="group">
          {failed.has(key) ? (
            <button
              className="focus-ring my-0.5 inline-flex h-7 items-center gap-1.5 rounded-xs px-2 text-xs font-medium text-danger-ink hover:bg-danger-soft"
              onClick={() => void onLoad(folderId)}
              style={{ marginLeft: `${indent + 30}px` }}
              type="button"
            >
              <RotateCw aria-hidden="true" className="size-3" />
              {t("drive.tree.retry")}
            </button>
          ) : null}
          {!isLoading && childFolders && !hasKnownChildren ? (
            <p className="py-1 pr-2 text-xs text-ink-subtle" style={{ paddingLeft: `${indent + 48}px` }}>
              {t("drive.tree.empty")}
            </p>
          ) : null}
          {childFolders
            ?.filter((child) => child.id !== folderId && !ancestorIds.has(child.id))
            .map((child) => (
              <FolderNode
                {...props}
                ancestorIds={new Set([...ancestorIds, ...(folderId ? [folderId] : [])])}
                depth={depth + 1}
                folder={child}
                key={child.id}
                label={child.name}
              />
            ))}
        </div>
      ) : null}
    </div>
  );
}

export function FolderGlyph({ open, root }: { open: boolean; root: boolean }) {
  if (root) {
    return <HardDrive aria-hidden="true" className="size-4 shrink-0 text-ink-muted" strokeWidth={1.75} />;
  }

  const Icon = open ? FolderOpen : Folder;

  return (
    <Icon
      aria-hidden="true"
      className="size-4 shrink-0 text-kind-folder"
      fill="currentColor"
      fillOpacity={0.22}
      strokeWidth={1.75}
    />
  );
}
