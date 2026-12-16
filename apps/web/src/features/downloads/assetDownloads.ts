import type {
  BentoDesktopBridge,
  DownloadEntry,
  DownloadRequestItem,
  DownloadStartResult,
} from "../../../../desktop/src/shared/contracts";
import { desktopBridge } from "../../api/settingsDesktop";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { downloadUrl } from "../quicklook/quickLookModel";

export type { DownloadEntry };

/** What a download needs to know about a vault file. */
export type DownloadableAsset = {
  id: string;
  name: string;
  sizeBytes?: number | null;
  /** Browser-only attachment URL; defaults to `/api/assets/{id}/download`. */
  href?: string;
};

type DownloadsBridge = BentoDesktopBridge["downloads"];

/** The desktop host's download manager, or null in a browser and in older desktop builds. */
export function desktopDownloads(): DownloadsBridge | null {
  const downloads = (desktopBridge() as { downloads?: Partial<DownloadsBridge> } | null)?.downloads;
  return downloads && typeof downloads.start === "function" && typeof downloads.onChanged === "function"
    ? (downloads as DownloadsBridge)
    : null;
}

/**
 * Saves vault files to the computer. On desktop the host streams them to the Downloads folder (or asks where) and
 * reports progress in the downloads tray; in a browser each file opens as an attachment the browser saves.
 */
export async function downloadAssets(assets: DownloadableAsset[]): Promise<DownloadStartResult> {
  if (assets.length === 0) return { canceled: false, started: 0 };
  const downloads = desktopDownloads();
  if (!downloads) {
    for (const asset of assets)
      window.open(asset.href ?? downloadUrl({ id: asset.id }), "_blank", "noopener,noreferrer");
    return { canceled: false, started: assets.length };
  }
  const items: DownloadRequestItem[] = assets.map((asset) => ({
    assetId: asset.id,
    name: asset.name || "download",
    ...(typeof asset.sizeBytes === "number" && asset.sizeBytes >= 0 ? { sizeBytes: asset.sizeBytes } : {}),
  }));
  try {
    return await downloads.start({ items });
  } catch {
    showToast({ message: t("downloads.startFailed"), tone: "danger" });
    return { canceled: false, started: 0 };
  }
}

/**
 * Click handler for `<a download>` links: on desktop it hands the file to the host's download manager (the desktop
 * web view does not save attachments itself); in a browser it lets the link do its job.
 */
export function interceptDownloadClick(asset: DownloadableAsset) {
  return (event: { preventDefault(): void }) => {
    if (!desktopDownloads()) return;
    event.preventDefault();
    void downloadAssets([asset]);
  };
}
