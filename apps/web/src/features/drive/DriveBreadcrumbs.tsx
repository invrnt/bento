import { HardDrive } from "lucide-react";
import type { ReactNode } from "react";

import type { DriveBreadcrumb } from "../../api/drive";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { Breadcrumb } from "../../components/Breadcrumb";
import type { MenuItem } from "../../components/Menu";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import type { DriveDragItem } from "./dragMove";
import { useFolderDropTarget } from "./dragMove";
import { breadcrumbFolderIds } from "./driveBrowserModel";
import type { FolderRef } from "./driveMenus";

type DriveBreadcrumbsProps = {
  breadcrumbs: DriveBreadcrumb[];
  folderId: string | null;
  folderMenu: (folder: FolderRef) => MenuItem[];
  moveItems: (items: DriveDragItem[], target: FolderRef) => void;
  navigate: (folderId: string | null) => void;
};

/** The open folder's path; every crumb navigates, takes drops and has the folder menu. */
export function DriveBreadcrumbs({ breadcrumbs, folderId, folderMenu, moveItems, navigate }: DriveBreadcrumbsProps) {
  return (
    <Breadcrumb
      className="-ml-1.5"
      items={breadcrumbs.map((item) => ({
        current: item.folder_id === folderId,
        href: item.folder_id ? `/drive/folders/${item.folder_id}` : "/drive",
        icon: item.folder_id === null ? <HardDrive /> : undefined,
        label: item.name,
        onNavigate: () => navigate(item.folder_id),
      }))}
      label={t("drive.breadcrumb.label")}
      wrapItem={(crumb, _item, index) => {
        const target = breadcrumbs[index];
        return target ? (
          <BreadcrumbDropZone
            menu={() => folderMenu({ id: target.folder_id, name: target.name })}
            menuLabel={`${t("drive.action.menu")} ${target.name}`}
            onDrop={(items) => moveItems(items, { id: target.folder_id, name: target.name })}
            targetId={target.folder_id}
            targetPath={breadcrumbFolderIds(breadcrumbs.slice(0, index + 1))}
          >
            {crumb}
          </BreadcrumbDropZone>
        ) : (
          crumb
        );
      }}
    />
  );
}

/** A breadcrumb that takes drops (moving up the path works even where the folder tree is hidden) and has a menu. */
function BreadcrumbDropZone({
  children,
  menu,
  menuLabel,
  onDrop,
  targetId,
  targetPath,
}: {
  children: ReactNode;
  menu: () => MenuItem[];
  menuLabel: string;
  onDrop: (items: DriveDragItem[]) => void;
  targetId: string | null;
  targetPath: readonly string[];
}) {
  const drop = useFolderDropTarget({ onDrop, targetId, targetPath });

  return (
    <ActionContextMenu items={menu} label={menuLabel}>
      <span
        {...drop.props}
        className={cx(
          "inline-flex min-w-0 rounded-xs transition-[background-color,box-shadow] duration-150",
          drop.over ? "bg-accent-soft text-ink ring-2 ring-inset ring-accent" : undefined,
        )}
        data-drop-target={drop.over ? "" : undefined}
      >
        {children}
      </span>
    </ActionContextMenu>
  );
}
