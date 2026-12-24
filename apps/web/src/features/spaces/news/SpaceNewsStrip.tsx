import { Sparkles, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { ApiClient } from "../../../api/client";
import { clientForSpace } from "../../../api/client";
import type * as Api from "../../../api/generated/schema";
import { assetThumbnailUrl } from "../../../api/photos";
import type { Space, SpaceEvent } from "../../../api/spaces";
import { IconButton } from "../../../components/IconButton";
import { Thumbnail } from "../../../components/Thumbnail";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import type { ChangeStream } from "../../../lib/changeStream";
import { rescueFocus } from "../../../lib/focus";
import { formatCount, formatMessage } from "../../../lib/format";
import { openDriveFolder } from "../../drive/driveLocation";
import { spaceName } from "../spaceModel";
import { newestUnseen, newsDay, newsKey, newsMessage } from "./newsModel";
import type { NewsApi } from "./useSpaceNews";
import { useSpaceNews } from "./useSpaceNews";

export type SpaceNewsStripProps = {
  api?: NewsApi;
  /** Where the detail of a file is asked for. */
  client?: ApiClient;
  /** Shows a photo of the news in the viewer. */
  onOpenAsset: (assetId: string) => void;
  space: Space;
  stream?: ChangeStream | null;
};

/**
 * What others added since the last visit, above the timeline of Fotos: "Carlos añadió 24 fotos · hoy". Opening or
 * dismissing it marks it as seen here; the notifications are the desktop host's.
 */
export function SpaceNewsStrip({ api, client, onOpenAsset, space, stream }: SpaceNewsStripProps) {
  const { events, markSeen } = useSpaceNews(space.id, api, stream);
  /** The one being looked at: it stays after it is marked as seen, until it is closed. */
  const [opened, setOpened] = useState<SpaceEvent | null>(null);
  /** Hidden here even when the mark could not be saved. */
  const [closed, setClosed] = useState<ReadonlySet<string>>(new Set());

  const listRef = useRef<HTMLUListElement | null>(null);

  // The button that opened the list is gone: the focus goes on to the first item of it.
  useEffect(() => {
    if (opened) listRef.current?.querySelector("button")?.focus();
  }, [opened]);

  // With no other news to take its place the whole strip is gone, and the focus with it.
  useEffect(() => {
    if (closed.size > 0) rescueFocus();
  }, [closed]);

  /** Grows with each item opened: an answer that comes late, or after leaving the page, opens nothing. */
  const opening = useRef(0);
  useEffect(
    () => () => {
      opening.current += 1;
    },
    [],
  );

  const event = opened ?? newestUnseen(events.filter((candidate) => !closed.has(newsKey(candidate))));
  if (!event) return null;

  const samples = event.sample_asset_ids;
  const message = newsMessage(event);

  /** The viewer is for photos and videos; any other file is shown in its folder of Drive. */
  async function openItem(news: SpaceEvent, assetId: string) {
    opening.current += 1;
    const mine = opening.current;
    if (news.media_count === news.count) {
      onOpenAsset(assetId);
      return;
    }
    try {
      // The news do not say which of a mix are photos.
      const asset = await clientForSpace(space.id, client).request<Pick<Api.AssetResponse, "folder_id" | "kind">>(
        `/photos/${encodeURIComponent(assetId)}`,
      );
      if (mine !== opening.current) return;
      if (asset.kind === "image" || asset.kind === "video") onOpenAsset(assetId);
      else openDriveFolder(asset.folder_id, `asset:${assetId}`, space.id);
    } catch {
      if (mine !== opening.current) return;
      showToast({ message: formatMessage("spaceNews.openFailed", { space: spaceName(space) }), tone: "danger" });
    }
  }

  function open(news: SpaceEvent) {
    if (opened) return;
    void markSeen(news);
    if (samples.length === 1) {
      setClosed((current) => new Set(current).add(newsKey(news)));
      void openItem(news, samples[0]);
      return;
    }
    setOpened(news);
  }

  function close(news: SpaceEvent) {
    // An open one was marked when it was opened.
    if (!opened) void markSeen(news);
    setClosed((current) => new Set(current).add(newsKey(news)));
    setOpened(null);
  }

  return (
    <aside
      aria-label={formatMessage("spaceNews.label", { space: spaceName(space) })}
      className="mb-4 grid gap-2 rounded-lg border border-line bg-raised py-1.5 pl-3 pr-1.5 shadow-xs"
    >
      <div className="flex min-h-9 items-center gap-3">
        <Sparkles aria-hidden="true" className="size-4 shrink-0 text-accent-ink" />
        <p aria-live="polite" className="min-w-0 flex-1 truncate text-base text-ink">
          <span className="font-medium">{message}</span>
          <span className="text-ink-muted"> · {newsDay(event.day)}</span>
        </p>
        {!opened && samples.length > 0 ? (
          <button
            aria-label={`${t("spaceNews.open")}: ${message}`}
            className="focus-ring h-8 shrink-0 rounded-sm px-2.5 text-sm font-medium text-accent-ink hover:bg-hover"
            onClick={() => open(event)}
            type="button"
          >
            {t("spaceNews.open")}
          </button>
        ) : null}
        <IconButton icon={<X />} label={t("spaceNews.dismiss")} onClick={() => close(event)} size="sm" />
      </div>
      {opened ? (
        <>
          <ul aria-label={message} className="flex gap-2 overflow-x-auto p-1" ref={listRef}>
            {samples.map((assetId, index) => (
              <li className="shrink-0" key={assetId}>
                <button
                  aria-label={formatMessage("spaceNews.openItem", {
                    position: formatCount(index + 1),
                    total: formatCount(samples.length),
                  })}
                  className="focus-ring block size-20 rounded-md"
                  onClick={() => void openItem(event, assetId)}
                  type="button"
                >
                  <Thumbnail alt="" src={assetThumbnailUrl({ id: assetId })}>
                    {formatCount(index + 1)}
                  </Thumbnail>
                </button>
              </li>
            ))}
          </ul>
          {samples.length < event.count ? (
            <p className="px-1 pb-1 text-sm text-ink-muted">
              {formatMessage("spaceNews.latest", { count: formatCount(samples.length) })}
            </p>
          ) : null}
        </>
      ) : null}
    </aside>
  );
}
