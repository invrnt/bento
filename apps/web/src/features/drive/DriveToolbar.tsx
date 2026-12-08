import {
  ChevronDown,
  CornerDownLeft,
  FolderPlus,
  FolderUp,
  Import,
  LayoutGrid,
  List,
  Search,
  Upload,
  X,
} from "lucide-react";
import type { KeyboardEvent as ReactKeyboardEvent } from "react";

import { Button } from "../../components/Button";
import { IconButton } from "../../components/IconButton";
import { Input } from "../../components/Input";
import { Menu } from "../../components/Menu";
import { SegmentedControl } from "../../components/SegmentedControl";
import { t } from "../../i18n/dictionary";
import type { LayoutMode } from "./driveBrowserModel";

type DriveToolbarProps = {
  canSubmitSearch: boolean;
  layout: LayoutMode;
  onClearSearch: () => void;
  onLayoutChange: (layout: LayoutMode) => void;
  onNewFolder: () => void;
  onQueryChange: (query: string) => void;
  onSubmitSearch: () => void;
  query: string;
  showingSearch: boolean;
};

/** Search box, "Nueva carpeta" and the grid/list switch under the page title. */
export function DriveToolbar({
  canSubmitSearch,
  layout,
  onClearSearch,
  onLayoutChange,
  onNewFolder,
  onQueryChange,
  onSubmitSearch,
  query,
  showingSearch,
}: DriveToolbarProps) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      {/* biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization */}
      <form
        className="min-w-0 max-w-md flex-1 basis-64"
        onSubmit={(event) => {
          event.preventDefault();
          onSubmitSearch();
        }}
        role="search"
      >
        <Input
          hideLabel
          label={t("drive.search.label")}
          leadingIcon={<Search />}
          onChange={(event) => onQueryChange(event.currentTarget.value)}
          onKeyDown={(event: ReactKeyboardEvent<HTMLInputElement>) => {
            if (event.key === "Escape" && (query || showingSearch)) {
              event.preventDefault();
              onClearSearch();
            }
          }}
          placeholder={t("drive.search.placeholder")}
          trailing={
            canSubmitSearch ? (
              <IconButton
                icon={<CornerDownLeft />}
                label={t("drive.search.submit")}
                onClick={onSubmitSearch}
                size="sm"
              />
            ) : showingSearch ? (
              <IconButton icon={<X />} label={t("drive.search.clear")} onClick={onClearSearch} size="sm" />
            ) : null
          }
          type="search"
          value={query}
        />
      </form>
      <div className="ml-auto flex items-center gap-2">
        <Button leadingIcon={<FolderPlus />} onClick={onNewFolder} variant="ghost">
          {t("drive.folder.new")}
        </Button>
        <SegmentedControl
          ariaLabel={t("drive.layout.label")}
          iconOnly
          onChange={onLayoutChange}
          options={[
            { icon: <LayoutGrid />, label: t("drive.layout.grid"), value: "grid" },
            { icon: <List />, label: t("drive.layout.list"), value: "list" },
          ]}
          value={layout}
        />
      </div>
    </div>
  );
}

type DriveAddActionsProps = {
  onImport: () => void;
  pickFiles: () => void;
  pickFolder: () => void;
  uploading: boolean;
};

/** The page header's "Subir" button and its menu (upload a folder, import from Telegram). */
export function DriveAddActions({ onImport, pickFiles, pickFolder, uploading }: DriveAddActionsProps) {
  return (
    <div className="flex items-center gap-1">
      <Button disabled={uploading} leadingIcon={<Upload />} onClick={pickFiles} variant="primary">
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
export function DriveEmptyActions({ onImport, pickFiles, pickFolder, uploading }: DriveAddActionsProps) {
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
