import { Copy, Download, Eye, Send } from "lucide-react";

import type { MenuItem } from "../../components/Menu";
import { t } from "../../i18n/dictionary";
import type { QuickLookItem } from "../quicklook/quickLookModel";

export type DocumentActionHandlers = {
  onCopyName: (item: QuickLookItem) => void;
  onDownload: (item: QuickLookItem) => void;
  onQuickLook: (item: QuickLookItem) => void;
  onShare: (item: QuickLookItem) => void;
};

/** Entries shared by a document's `…` menu and its right-click menu. */
export function documentActions(item: QuickLookItem, handlers: DocumentActionHandlers): MenuItem[] {
  return [
    { icon: <Eye />, id: "quicklook", label: t("quicklook.action"), onSelect: () => handlers.onQuickLook(item) },
    { icon: <Send />, id: "share", label: t("share.action"), onSelect: () => handlers.onShare(item) },
    { icon: <Download />, id: "download", label: t("quicklook.download"), onSelect: () => handlers.onDownload(item) },
    {
      icon: <Copy />,
      id: "copy-name",
      label: t("documents.copyName"),
      onSelect: () => handlers.onCopyName(item),
      separatorBefore: true,
    },
  ];
}
