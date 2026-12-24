import { Sparkles, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { assetThumbnailUrl } from "../../../api/photos";
import type { Space, SpaceEvent, SpaceEventItem } from "../../../api/spaces";
import { IconButton } from "../../../components/IconButton";
import { Thumbnail } from "../../../components/Thumbnail";
import { t } from "../../../i18n/dictionary";
import type { ChangeStream } from "../../../lib/changeStream";
import { cx } from "../../../lib/cx";
import { rescueFocus } from "../../../lib/focus";
import { formatCount, formatMessage } from "../../../lib/format";
import { openDriveFolder } from "../../drive/driveLocation";
import { FileTypeIcon } from "../../drive/FileTypeIcon";
import { spaceName } from "../spaceModel";
import { newestUnseen, newsDay, newsKey, newsMessage } from "./newsModel";
import type { NewsApi } from "./useSpaceNews";
import { useSpaceNews } from "./useSpaceNews";

export type SpaceNewsStripProps = {
  api?: NewsApi;
  /** Shows a photo of the news in the viewer. */
  onOpenAsset: (assetId: string) => void;
  space: Space;
  stream?: ChangeStream | null;
};

const isMedia = (item: SpaceEventItem) => item.kind === "image" || item.kind === "video";

/**
 * What others added since the last visit, above the timeline of Fotos: "Carlos añadió 24 fotos · hoy". Opening or
 * dismissing it marks it as seen here; the notifications are the desktop host's.
 */
export function SpaceNewsStrip({ api, onOpenAsset, space, stream }: SpaceNewsStripProps) {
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

  const event = opened ?? newestUnseen(events.filter((candidate) => !closed.has(newsKey(candidate))));
  if (!event) return null;

  const { samples } = event;
  const message = newsMessage(event);

  /** The viewer is for photos and videos; any other file is shown in its folder of Drive. */
  function openItem(item: SpaceEventItem) {
    if (isMedia(item)) onOpenAsset(item.asset_id);
    else openDriveFolder(item.folder_id, `asset:${item.asset_id}`, space.id);
  }

  function open(news: SpaceEvent) {
    if (opened) return;
    void markSeen(news);
    if (samples.length === 1) {
      setClosed((current) => new Set(current).add(newsKey(news)));
      openItem(samples[0]);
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
      className="mb-4 grid grid-cols-[minmax(0,1fr)] gap-2 rounded-lg border border-line bg-raised py-1.5 pl-3 pr-1.5 shadow-xs"
    >
      <div className="flex min-h-9 items-center gap-3">
        <Sparkles aria-hidden="true" className="size-4 shrink-0 text-accent-ink" />
        <p aria-live="polite" className="line-clamp-2 min-w-0 flex-1 text-base text-ink">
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
            {samples.map((item, index) => (
              <li className="shrink-0" key={item.asset_id}>
                <button
                  aria-label={formatMessage("spaceNews.openItem", {
                    name: item.name,
                    position: formatCount(index + 1),
                    total: formatCount(samples.length),
                  })}
                  className={cx("focus-ring block h-20 rounded-md", isMedia(item) ? "w-20" : "w-32")}
                  onClick={() => openItem(item)}
                  title={item.name}
                  type="button"
                >
                  {isMedia(item) ? (
                    <Thumbnail alt="" src={assetThumbnailUrl({ id: item.asset_id })}>
                      {formatCount(index + 1)}
                    </Thumbnail>
                  ) : (
                    <span className="flex size-full flex-col items-center justify-center gap-1.5 rounded-md bg-sunken px-2">
                      <FileTypeIcon name={item.name} size="list" type="asset" />
                      <span className="w-full truncate text-center text-xs text-ink">{item.name}</span>
                    </span>
                  )}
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
