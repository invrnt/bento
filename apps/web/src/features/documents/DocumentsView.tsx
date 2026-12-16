import { MoreHorizontal, Send } from "lucide-react";
import { useMemo, useState } from "react";

import type { SearchHit } from "../../api/search";
import { ActionContextMenu } from "../../components/ActionContextMenu";
import { IconButton } from "../../components/IconButton";
import { Menu } from "../../components/Menu";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { formatMessage } from "../../lib/format";
import { downloadAssets } from "../downloads/assetDownloads";
import { openDriveFolder } from "../drive/driveLocation";
import { QuickLook } from "../quicklook/QuickLook";
import type { QuickLookItem } from "../quicklook/quickLookModel";
import { downloadUrl, quickLookKind, useQuickLook } from "../quicklook/quickLookModel";
import type { SearchViewProps } from "../search";
import { SearchView } from "../search";
import { SearchResultsList } from "../search/SearchResultsList";
import type { ShareApi, ShareTarget } from "../share/ShareToTelegramDialog";
import { ShareToTelegramDialog } from "../share/ShareToTelegramDialog";
import type { DocumentActionHandlers } from "./documentActions";
import { documentActions } from "./documentActions";

export type DocumentsViewProps = Omit<SearchViewProps, "renderResults" | "scope"> & {
  shareApi?: ShareApi;
};

export function DocumentsView({ shareApi, ...props }: DocumentsViewProps) {
  return (
    <SearchView
      {...props}
      renderResults={(items) => <DocumentResults items={items} shareApi={shareApi} />}
      scope="documents"
    />
  );
}

/** Results open in Quick Look (click, Enter or Space) and can be sent by Telegram. */
function DocumentResults({ items, shareApi }: { items: SearchHit[]; shareApi?: ShareApi }) {
  const quickLookItems = useMemo(() => documentQuickLookItems(items), [items]);
  const quickLook = useQuickLook(quickLookItems);
  const [shareTarget, setShareTarget] = useState<ShareTarget | null>(null);

  const handlers: DocumentActionHandlers = {
    onCopyName: (item) => void copyName(item.name),
    onDownload: (item) =>
      void downloadAssets([{ href: downloadUrl(item), id: item.id, name: item.name, sizeBytes: item.sizeBytes }]),
    onQuickLook: (item) => quickLook.open(item.id),
    onShare: (item) => setShareTarget({ id: item.id, name: item.name }),
  };

  function itemFor(hit: SearchHit): QuickLookItem | undefined {
    return quickLookItems.find((item) => item.id === hit.asset_id);
  }

  /** The hit's handlers, with "Abrir ubicación" when the search reported its folder. */
  function handlersFor(hit: SearchHit): DocumentActionHandlers {
    const folderId = hit.folder_id;
    return folderId === undefined
      ? handlers
      : { ...handlers, onOpenLocation: (item) => openDriveFolder(folderId, `asset:${item.id}`) };
  }

  return (
    <>
      <SearchResultsList
        items={items}
        onOpenItem={(hit) => {
          if (hit.asset_id) {
            quickLook.open(hit.asset_id);
          }
        }}
        renderItemActions={(hit) => {
          const item = itemFor(hit);
          return item ? (
            <Menu
              items={documentActions(item, handlersFor(hit))}
              label={formatMessage("documents.actions", { name: hit.title })}
              trigger={<MoreHorizontal aria-hidden="true" />}
              triggerVariant="ghost"
            />
          ) : null;
        }}
        wrapItem={(hit, row) => {
          const item = itemFor(hit);
          return item ? (
            <ActionContextMenu
              items={() => documentActions(item, handlersFor(hit))}
              label={formatMessage("documents.actions", { name: hit.title })}
            >
              {row}
            </ActionContextMenu>
          ) : (
            row
          );
        }}
      />
      <QuickLook
        actions={(item) => (
          <IconButton
            icon={<Send />}
            label={t("share.action")}
            onClick={() => setShareTarget({ id: item.id, name: item.name })}
            size="lg"
            tooltipSide="bottom"
            variant="overlay"
          />
        )}
        controller={quickLook}
      />
      <ShareToTelegramDialog api={shareApi} onClose={() => setShareTarget(null)} target={shareTarget} />
    </>
  );
}

async function copyName(name: string) {
  if (await copyText(name)) {
    showToast({ message: t("documents.toast.nameCopied"), tone: "success" });
  } else {
    showToast({ message: t("documents.toast.copyFailed"), tone: "danger" });
  }
}

/** One Quick Look item per asset (several PDF pages of one file collapse into it). */
export function documentQuickLookItems(hits: SearchHit[]): QuickLookItem[] {
  const seen = new Set<string>();
  const items: QuickLookItem[] = [];

  for (const hit of hits) {
    if (!hit.asset_id || seen.has(hit.asset_id)) {
      continue;
    }
    seen.add(hit.asset_id);
    items.push({
      id: hit.asset_id,
      kind:
        hit.type === "pdf_page"
          ? "pdf"
          : hit.type === "photo"
            ? "image"
            : hit.type === "video"
              ? "video"
              : quickLookKind(hit.title),
      name: hit.title,
    });
  }

  return items;
}
