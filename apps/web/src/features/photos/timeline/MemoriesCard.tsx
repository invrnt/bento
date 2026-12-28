import { MonitorPlay, X } from "lucide-react";
import { useState } from "react";

import { assetThumbnailUrl } from "../../../api/photos";
import { IconButton } from "../../../components/IconButton";
import { t } from "../../../i18n/dictionary";
import { formatMessage, formatNumber } from "../../../lib/format";
import type { MemoryItem } from "./types";

const dismissKey = "bento.photos.memories.dismissed";
const enabledKey = "bento.photos.memories.enabled";

/** Off switch for Recuerdos (Ajustes): on unless explicitly turned off on this device. */
export function memoriesEnabled(): boolean {
  try {
    return window.localStorage.getItem(enabledKey) !== "false";
  } catch {
    return true;
  }
}

export function setMemoriesEnabled(enabled: boolean): void {
  try {
    window.localStorage.setItem(enabledKey, enabled ? "true" : "false");
  } catch {
    // Storage blocked: the default (on) applies.
  }
}

export function readDismissedDay(): string | null {
  try {
    return window.localStorage.getItem(dismissKey);
  } catch {
    return null;
  }
}

function writeDismissedDay(day: string) {
  try {
    window.localStorage.setItem(dismissKey, day);
  } catch {
    // Storage blocked: the card simply comes back next visit.
  }
}

export type MemoriesCardProps = {
  items: MemoryItem[];
  onOpen: (item: MemoryItem) => void;
  /** Plays the first memory as a slideshow. */
  onPlay?: (item: MemoryItem) => void;
  today: string;
};

/** One quiet line at the top of Fotos: "Hace 3 años · 12 fotos". Dismissed per day. */
export function MemoriesCard({ items, onOpen, onPlay, today }: MemoriesCardProps) {
  const [dismissed, setDismissed] = useState(() => readDismissedDay() === today);

  if (dismissed || items.length === 0) {
    return null;
  }

  const [first, ...rest] = items;

  return (
    <aside
      aria-label={t("memories.label")}
      className="mb-4 flex h-14 items-center gap-3 rounded-lg border border-line bg-raised pl-2 pr-1 shadow-xs"
    >
      <button
        className="focus-ring group/memory flex min-w-0 flex-1 items-center gap-3 rounded-md py-1 text-left"
        onClick={() => onOpen(first)}
        type="button"
      >
        <img
          alt=""
          className="size-10 shrink-0 rounded-sm bg-sunken object-cover"
          loading="lazy"
          src={assetThumbnailUrl({ id: first.cover_asset_id })}
        />
        <span className="min-w-0 truncate text-base font-medium text-ink group-hover/memory:text-accent-ink">
          {formatMessage(first.years_ago === 1 ? "memories.cardLastYear" : "memories.card", {
            count: formatNumber(first.count),
            years: formatNumber(first.years_ago),
          })}
        </span>
      </button>
      {rest.slice(0, 2).map((item) => (
        <button
          className="focus-ring hidden h-8 shrink-0 items-center rounded-full px-2.5 text-sm text-ink-muted transition-colors hover:bg-hover hover:text-ink sm:inline-flex"
          key={item.day}
          onClick={() => onOpen(item)}
          type="button"
        >
          {item.years_ago === 1
            ? t("memories.lastYear")
            : formatMessage("memories.years", { years: formatNumber(item.years_ago) })}
        </button>
      ))}
      {onPlay ? (
        <button
          aria-label={t("slideshow.playMemory")}
          className="focus-ring inline-flex h-8 shrink-0 items-center gap-1.5 rounded-full px-2.5 text-sm text-ink-muted transition-colors hover:bg-hover hover:text-ink"
          onClick={() => onPlay(first)}
          type="button"
        >
          <MonitorPlay aria-hidden="true" className="size-4" />
          <span className="hidden sm:inline">{t("slideshow.start")}</span>
        </button>
      ) : null}
      <IconButton
        icon={<X />}
        label={t("memories.dismiss")}
        onClick={() => {
          writeDismissedDay(today);
          setDismissed(true);
        }}
        size="sm"
      />
    </aside>
  );
}
