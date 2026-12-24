import { ChevronDown, FolderPlus, FolderUp, Import, Upload } from "lucide-react";
import { useId } from "react";

import { Button } from "../../components/Button";
import { Menu } from "../../components/Menu";
import { t } from "../../i18n/dictionary";
import { DestinationNote } from "../spaces/DestinationNote";

type DriveAddActionsProps = {
  /** "Se guardará en Familia", beside the buttons and as their description. */
  destination?: string | null;
  onImport: () => void;
  onNewFolder: () => void;
  pickFiles: () => void;
  pickFolder: () => void;
  uploading: boolean;
};

/** The page header's "Nueva carpeta", "Subir" and its menu (upload a folder, import from Telegram). */
export function DriveAddActions({
  destination = null,
  onImport,
  onNewFolder,
  pickFiles,
  pickFolder,
  uploading,
}: DriveAddActionsProps) {
  const destinationId = useId();
  return (
    <div className="flex flex-wrap items-center justify-end gap-1">
      <DestinationNote className="mr-2" id={destinationId} text={destination} />
      <Button className="mr-1" leadingIcon={<FolderPlus />} onClick={onNewFolder} variant="ghost">
        {t("drive.folder.new")}
      </Button>
      <Button
        aria-describedby={destination ? destinationId : undefined}
        disabled={uploading}
        leadingIcon={<Upload />}
        onClick={pickFiles}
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
