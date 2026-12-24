import { Download, ExternalLink, HardDriveDownload, Pencil, Pin, PinOff, Share2, Star, StarOff, X } from "lucide-react";
import type { ReactNode } from "react";

import { Button } from "../../../components/Button";
import { IconButton } from "../../../components/IconButton";
import { t } from "../../../i18n/dictionary";
import { formatBytes, formatMessage, formatNumber, formatPlural } from "../../../lib/format";
import { addedByText } from "../../spaces/addedBy";
import { entryKindLabel } from "../driveBrowserModel";
import type { DriveEntry } from "../driveModel";
import { FileTypeIcon } from "../FileTypeIcon";
import { SyncStateBadge } from "./SyncStateBadge";

export type DriveDetailsPaneActions = {
  download: (entry: DriveEntry) => void;
  isPinned: (entry: DriveEntry) => boolean;
  open: (entry: DriveEntry) => void;
  rename: (entry: DriveEntry) => void;
  share: (entry: DriveEntry) => void;
  toggleFavorite: (entry: DriveEntry) => void;
  togglePin: (entry: DriveEntry) => void;
};

export type DriveFolderSummary = { itemCount: number; name: string; totalBytes: number };

export type DriveDetailsPaneProps = {
  actions: DriveDetailsPaneActions;
  entries: DriveEntry[];
  folderSummary: DriveFolderSummary;
  /** Path of the open folder, e.g. "Universidad › Contaduría Pública". */
  location: string;
  onClose: () => void;
};

const maxListedNames = 5;

/** Right column: the open folder's summary, one entry's preview and metadata, or a multi-selection summary. */
export function DriveDetailsPane({ actions, entries, folderSummary, location, onClose }: DriveDetailsPaneProps) {
  return (
    <aside
      aria-label={t("drive.pane.label")}
      className="hidden min-h-0 w-80 shrink-0 flex-col border-l border-line bg-surface xl:flex"
    >
      <header className="flex h-11 shrink-0 items-center justify-between gap-2 pr-2 pl-4">
        <h2 className="text-sm font-semibold text-ink">{t("drive.pane.title")}</h2>
        <IconButton icon={<X />} label={t("drive.pane.close")} onClick={onClose} size="sm" tooltipSide="left" />
      </header>
      <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-4 pb-4">
        {entries.length === 0 ? (
          <FolderSummary summary={folderSummary} />
        ) : entries.length === 1 ? (
          entries[0].kind === "folder" ? (
            <FolderDetails actions={actions} entry={entries[0]} location={location} />
          ) : (
            <FileDetails actions={actions} entry={entries[0]} location={location} />
          )
        ) : (
          <SelectionSummary entries={entries} />
        )}
      </div>
    </aside>
  );
}

function FolderSummary({ summary }: { summary: DriveFolderSummary }) {
  const count = formatPlural(summary.itemCount, { one: "drive.pane.items.one", other: "drive.pane.items.other" });
  const meta = [count, summary.totalBytes > 0 ? formatBytes(summary.totalBytes) : ""].filter(Boolean).join(" · ");

  return (
    <>
      <div className="flex items-center gap-3">
        <FileTypeIcon name={summary.name} type="folder" />
        <div className="min-w-0">
          <p className="text-md font-semibold break-words text-ink">{summary.name}</p>
          <p className="mt-0.5 text-xs text-ink-muted">{meta}</p>
        </div>
      </div>
      <p className="text-sm text-ink-subtle">{t("drive.pane.empty")}</p>
    </>
  );
}

type EntryDetailsProps = { actions: DriveDetailsPaneActions; entry: DriveEntry; location: string };

function FileDetails({ actions, entry, location }: EntryDetailsProps) {
  const asset = entry.asset;
  const favorite = Boolean(asset?.favorite);
  const kind = entryKindLabel(entry);
  const size = formatBytes(entry.sizeBytes);
  const addedBy = addedByText(asset?.added_by, asset?.created_at);
  const offline = Boolean(asset?.locally_available || asset?.offline_pinned);
  const dimensions =
    asset?.width && asset.height
      ? formatMessage("drive.pane.dimensions", { height: formatNumber(asset.height), width: formatNumber(asset.width) })
      : "";

  return (
    <>
      <div className="grid h-44 shrink-0 place-items-center overflow-hidden rounded-md border border-line bg-sunken">
        {entry.thumbnailUrl ? (
          <img
            alt=""
            className="h-full w-full object-contain"
            data-testid="drive-pane-preview"
            draggable={false}
            src={entry.thumbnailUrl}
          />
        ) : (
          <FileTypeIcon className="size-20" mimeType={entry.mimeType} name={entry.name} type="asset" />
        )}
      </div>
      <div>
        <p className="flex items-start gap-1.5 text-md font-semibold break-words text-ink">
          <span className="min-w-0 break-words">{entry.name}</span>
          {favorite ? (
            <Star
              aria-label={t("drive.pane.favorited")}
              className="mt-1 size-3.5 shrink-0 text-warning"
              fill="currentColor"
              role="img"
            />
          ) : null}
        </p>
        <p className="mt-0.5 text-xs text-ink-muted">{[kind, size].filter(Boolean).join(" · ")}</p>
      </div>
      <div className="flex items-center gap-1.5">
        <Button
          className="flex-1"
          leadingIcon={<ExternalLink />}
          onClick={() => actions.open(entry)}
          size="sm"
          variant="primary"
        >
          {t("drive.pane.open")}
        </Button>
        <IconButton
          icon={<Share2 />}
          label={t("drive.pane.share")}
          onClick={() => actions.share(entry)}
          variant="secondary"
        />
        <IconButton
          icon={<Download />}
          label={t("drive.pane.download")}
          onClick={() => actions.download(entry)}
          variant="secondary"
        />
        <IconButton
          aria-pressed={favorite}
          icon={favorite ? <StarOff /> : <Star />}
          label={favorite ? t("drive.pane.unfavorite") : t("drive.pane.favorite")}
          onClick={() => actions.toggleFavorite(entry)}
          tooltipSide="left"
          variant="secondary"
        />
      </div>
      <Properties>
        <Property label={t("drive.pane.field.kind")}>{kind}</Property>
        {entry.sizeBytes !== undefined ? (
          <Property label={t("drive.pane.field.size")}>
            {formatMessage("drive.pane.sizeExact", { bytes: formatNumber(entry.sizeBytes), size })}
          </Property>
        ) : null}
        {location ? <Property label={t("drive.pane.field.location")}>{location}</Property> : null}
        {addedBy ? <Property label={t("spaces.addedBy.label")}>{addedBy}</Property> : null}
        {asset?.created_at ? (
          <Property label={t("drive.pane.field.created")}>{formatDateTime(asset.created_at)}</Property>
        ) : null}
        {entry.updatedAt ? (
          <Property label={t("drive.pane.field.modified")}>{formatDateTime(entry.updatedAt)}</Property>
        ) : null}
        {asset?.taken_at ? (
          <Property label={t("drive.pane.field.taken")}>{formatDateTime(asset.taken_at)}</Property>
        ) : null}
        {dimensions ? <Property label={t("drive.pane.field.dimensions")}>{dimensions}</Property> : null}
        {asset ? (
          <Property label={t("drive.pane.field.state")}>
            <SyncStateBadge asset={asset} variant="label" />
          </Property>
        ) : null}
      </Properties>
      {offline ? (
        <p className="flex items-center gap-2 text-xs text-ink-muted">
          <HardDriveDownload aria-hidden="true" className="size-3.5 shrink-0" />
          {t("drive.pane.offline")}
        </p>
      ) : null}
      <RenameButton onClick={() => actions.rename(entry)} />
    </>
  );
}

function FolderDetails({ actions, entry, location }: EntryDetailsProps) {
  const pinned = actions.isPinned(entry);
  const addedBy = addedByText(entry.folder?.added_by, entry.folder?.created_at);

  return (
    <>
      <div className="flex items-center gap-3">
        <FileTypeIcon name={entry.name} type="folder" />
        <div className="min-w-0">
          <p className="text-md font-semibold break-words text-ink">{entry.name}</p>
          {typeof entry.itemCount === "number" ? (
            <p className="mt-0.5 text-xs text-ink-muted">
              {formatPlural(entry.itemCount, { one: "drive.pane.items.one", other: "drive.pane.items.other" })}
            </p>
          ) : null}
        </div>
      </div>
      <div className="flex items-center gap-1.5">
        <Button
          className="flex-1"
          leadingIcon={<ExternalLink />}
          onClick={() => actions.open(entry)}
          size="sm"
          variant="primary"
        >
          {t("drive.pane.open")}
        </Button>
        <IconButton
          aria-pressed={pinned}
          icon={pinned ? <PinOff /> : <Pin />}
          label={pinned ? t("drive.pane.unpin") : t("drive.pane.pin")}
          onClick={() => actions.togglePin(entry)}
          tooltipSide="left"
          variant="secondary"
        />
      </div>
      <Properties>
        {location ? <Property label={t("drive.pane.field.location")}>{location}</Property> : null}
        {addedBy ? <Property label={t("spaces.addedBy.label")}>{addedBy}</Property> : null}
        {entry.updatedAt ? (
          <Property label={t("drive.pane.field.modified")}>{formatDateTime(entry.updatedAt)}</Property>
        ) : null}
      </Properties>
      <RenameButton onClick={() => actions.rename(entry)} />
    </>
  );
}

function SelectionSummary({ entries }: { entries: DriveEntry[] }) {
  const totalBytes = entries.reduce((sum, entry) => sum + (entry.kind === "asset" ? (entry.sizeBytes ?? 0) : 0), 0);
  const kinds = new Map<string, number>();
  for (const entry of entries) {
    const label = entryKindLabel(entry);
    kinds.set(label, (kinds.get(label) ?? 0) + 1);
  }
  const hiddenCount = entries.length - maxListedNames;

  return (
    <>
      <p className="text-md font-semibold text-ink">
        {formatPlural(entries.length, { one: "drive.pane.selected.one", other: "drive.pane.selected.other" })}
      </p>
      <Properties>
        <Property label={t("drive.pane.field.totalSize")}>{formatBytes(totalBytes)}</Property>
        <Property label={t("drive.pane.field.kinds")}>
          <ul aria-label={t("drive.pane.field.kinds")} className="flex flex-col gap-0.5">
            {[...kinds].map(([label, count]) => (
              <li className="flex justify-between gap-2" key={label}>
                <span className="truncate">{label}</span>
                <span className="text-ink-muted tabular-nums">{formatNumber(count)}</span>
              </li>
            ))}
          </ul>
        </Property>
      </Properties>
      <ul className="flex flex-col gap-1.5 text-sm text-ink">
        {entries.slice(0, maxListedNames).map((entry) => (
          <li className="flex min-w-0 items-center gap-2" key={`${entry.kind}:${entry.id}`}>
            <FileTypeIcon mimeType={entry.mimeType} name={entry.name} size="list" type={entry.kind} />
            <span className="min-w-0 truncate">{entry.name}</span>
          </li>
        ))}
      </ul>
      {hiddenCount > 0 ? (
        <p className="text-xs text-ink-subtle">
          {formatMessage("drive.pane.more", { count: formatNumber(hiddenCount) })}
        </p>
      ) : null}
    </>
  );
}

function Properties({ children }: { children: ReactNode }) {
  return (
    <dl className="m-0 grid grid-cols-[5.5rem_minmax(0,1fr)] gap-x-2 gap-y-2 text-xs leading-[1.0625rem]">
      {children}
    </dl>
  );
}

function Property({ children, label }: { children: ReactNode; label: string }) {
  return (
    <>
      <dt className="text-ink-subtle">{label}</dt>
      <dd className="m-0 min-w-0 break-words text-ink">{children}</dd>
    </>
  );
}

function RenameButton({ onClick }: { onClick: () => void }) {
  return (
    <Button className="self-start" leadingIcon={<Pencil />} onClick={onClick} size="sm" variant="ghost">
      {t("drive.pane.rename")}
    </Button>
  );
}

function formatDateTime(value: string): string {
  const date = new Date(value);

  if (!value || Number.isNaN(date.getTime())) {
    return "—";
  }

  return new Intl.DateTimeFormat(t("app.locale"), { dateStyle: "medium", timeStyle: "short" }).format(date);
}
