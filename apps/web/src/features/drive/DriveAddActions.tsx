import { ChevronDown, FolderPlus, FolderUp, Import, Upload } from "lucide-react";

import { Button } from "../../components/Button";
import { Menu } from "../../components/Menu";
import { t } from "../../i18n/dictionary";

type DriveAddActionsProps = {
  /** "Se guardará en Familia", as the button's description. */
  destination?: string | null;
  onImport: () => void;
  onNewFolder: () => void;
  pickFiles: () => void;
  pickFolder: () => void;
  uploading: boolean;
};

/** The page header's "Nueva carpeta", "Subir" and its menu (upload a folder, import from Telegram). */
export function DriveAddActions({
  destination,
  onImport,
  onNewFolder,
  pickFiles,
  pickFolder,
  uploading,
}: DriveAddActionsProps) {
  return (
    <div className="flex items-center gap-1">
      <Button className="mr-1" leadingIcon={<FolderPlus />} onClick={onNewFolder} variant="ghost">
        {t("drive.folder.new")}
      </Button>
      <Button
        disabled={uploading}
        leadingIcon={<Upload />}
        onClick={pickFiles}
        title={destination ?? undefined}
        variant="primary"
      >
        {t("drive.upload.pick")}
      </Button>
      <Menu
        items={[
          {
            disabled: uploading,
            icon: <FolderUp />,
            id: "folder",
            label: t("drive.upload.pickFolder"),
            onSelect: pickFolder,
          },
          { icon: <Import />, id: "import", label: t("import.action"), onSelect: onImport },
        ]}
        label={t("drive.add.more")}
        trigger={<ChevronDown aria-hidden="true" />}
        triggerClassName="size-9 rounded-md"
      />
    </div>
  );
}

/** The empty folder's ways to fill it. */
export function DriveEmptyActions({
  onImport,
  pickFiles,
  pickFolder,
  uploading,
}: Omit<DriveAddActionsProps, "onNewFolder">) {
  return (
    <>
      <Button leadingIcon={<Import />} onClick={onImport} variant="ghost">
        {t("import.action")}
      </Button>
      <Button disabled={uploading} leadingIcon={<FolderUp />} onClick={pickFolder} variant="secondary">
        {t("drive.upload.pickFolder")}
      </Button>
      <Button disabled={uploading} leadingIcon={<Upload />} onClick={pickFiles} variant="primary">
        {t("drive.upload.pick")}
      </Button>
    </>
  );
}
