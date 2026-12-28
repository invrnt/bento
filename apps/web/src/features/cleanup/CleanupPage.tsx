import { ArrowLeft, Clapperboard, Heart, Images, Smartphone, Sparkle, Trash2 } from "lucide-react";
import { useId, useState } from "react";
import type { CleanupApi, CleanupGroup, CleanupKind } from "../../api/cleanup";
import type { PhotoAsset } from "../../api/photos";
import { assetThumbnailUrl } from "../../api/photos";
import { Button } from "../../components/Button";
import { CheckboxBox } from "../../components/Checkbox";
import { PageHeader } from "../../components/PageHeader";
import { SegmentedControl } from "../../components/SegmentedControl";
import { Spinner } from "../../components/Spinner";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { showToast } from "../../components/Toast";
import type { MessageKey } from "../../i18n/dictionary";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { appLocale, formatBytes, formatDuration, formatMessage, formatPlural } from "../../lib/format";
import { useSpaceApis } from "../spaces/SpaceContext";
import type { CleanupSelection } from "./cleanupModel";
import { groupSelectionState, monthLabel, selectableIds } from "./cleanupModel";
import { useCleanup } from "./useCleanup";

export type CleanupPageProps = {
  /** Replaces the space's cleanup API (tests, previews). */
  api?: CleanupApi;
  initialKind?: CleanupKind;
  onBack?: () => void;
};

const kindIcons: Record<CleanupKind, typeof Images> = {
  large_videos: Clapperboard,
  screenshots: Smartphone,
  similar: Images,
};

export function CleanupPage({ api, initialKind = "similar", onBack }: CleanupPageProps) {
  const spaceApis = useSpaceApis();
  const [kind, setKind] = useState<CleanupKind>(initialKind);
  const cleanup = useCleanup({ api: api ?? spaceApis.cleanup, kind });
  const { review, summary } = cleanup;

  async function moveToTrash() {
    try {
      const moved = await cleanup.moveToTrash();
      showToast({
        icon: <Trash2 />,
        message: formatPlural(moved, { one: "trash.toast.moved.one", other: "trash.toast.moved.other" }),
      });
    } catch {
      showToast({ message: t("cleanup.trash.failed"), tone: "danger" });
    }
  }

  const empty = review !== null && review.groups.length === 0;

  return (
    <div className="relative flex w-full flex-1 flex-col gap-4">
      <PageHeader
        description={t("cleanup.subtitle")}
        eyebrow={
          onBack ? (
            <button
              className="focus-ring -ml-1 inline-flex items-center gap-1 rounded-sm px-1 hover:text-ink"
              onClick={onBack}
              type="button"
            >
              <ArrowLeft aria-hidden="true" className="size-3.5" />
              {t("cleanup.back")}
            </button>
          ) : null
        }
        title={t("cleanup.title")}
      />
      <SegmentedControl
        ariaLabel={t("cleanup.kinds")}
        className="self-start"
        onChange={setKind}
        options={(["similar", "screenshots", "large_videos"] as const).map((value) => {
          const Icon = kindIcons[value];
          return { icon: <Icon aria-hidden="true" />, label: t(`cleanup.kind.${value}`), value };
        })}
        value={kind}
      />

      {cleanup.analysing && review ? (
        <p aria-live="polite" className="flex items-center gap-2 text-sm text-ink-muted" role="status">
          <Spinner />
          {formatMessage("cleanup.analysing", { count: review.pending })}
        </p>
      ) : review && review.pending > 0 ? (
        <p className="text-sm text-ink-muted">
          {formatPlural(review.pending, { one: "cleanup.analysingPaused.one", other: "cleanup.analysingPaused.other" })}
        </p>
      ) : null}

      {cleanup.loading ? (
        <LoadingState label={t("cleanup.loading")} />
      ) : cleanup.error ? (
        <ErrorState body={t("cleanup.error")} onRetry={cleanup.reload} />
      ) : empty ? (
        <EmptyState
          body={t(`cleanup.empty.${kind}.body` as MessageKey)}
          icon={<Sparkle />}
          title={t(`cleanup.empty.${kind}.title` as MessageKey)}
        />
      ) : review ? (
        <div className="flex flex-col gap-5 pb-24">
          {review.groups.map((group) => (
            <CleanupGroupSection
              group={group}
              key={group.key}
              kind={review.kind}
              onToggleAsset={cleanup.toggleAsset}
              onToggleGroup={() => cleanup.toggleGroup(group.key)}
              selection={cleanup.selection}
            />
          ))}
          {review.truncated ? <p className="text-sm text-ink-muted">{t("cleanup.truncated")}</p> : null}
        </div>
      ) : null}

      {review && !empty ? (
        <div className="sticky bottom-3 z-10 mt-auto flex flex-wrap items-center gap-3 rounded-xl border border-line bg-raised/95 px-4 py-3 shadow-lg backdrop-blur">
          <p aria-live="polite" className="min-w-0 flex-1 text-sm font-medium text-ink tabular-nums">
            {summary.count === 0
              ? t("cleanup.summary.none")
              : formatPlural(
                  summary.count,
                  { one: "cleanup.summary.one", other: "cleanup.summary.other" },
                  { size: formatBytes(summary.bytes) },
                )}
          </p>
          <Button
            disabled={summary.count === 0}
            leadingIcon={<Trash2 aria-hidden="true" />}
            loading={cleanup.busy}
            onClick={() => void moveToTrash()}
            variant="danger"
          >
            {t("cleanup.trash")}
          </Button>
        </div>
      ) : null}
    </div>
  );
}

type CleanupGroupSectionProps = {
  group: CleanupGroup;
  kind: CleanupKind;
  onToggleAsset: (assetId: string) => void;
  onToggleGroup: () => void;
  selection: CleanupSelection;
};

function groupTitle(kind: CleanupKind, group: CleanupGroup): string {
  const count = group.assets.length;
  if (kind === "similar") {
    return formatPlural(count, { one: "cleanup.similar.group.one", other: "cleanup.similar.group.other" });
  }
  if (kind === "screenshots") return monthLabel(group.key, appLocale()) ?? t("cleanup.screenshots.unknownMonth");
  return t("cleanup.videos.group");
}

function CleanupGroupSection({ group, kind, onToggleAsset, onToggleGroup, selection }: CleanupGroupSectionProps) {
  const title = groupTitle(kind, group);
  const state = groupSelectionState(group, selection);
  const details =
    kind === "screenshots"
      ? formatPlural(group.assets.length, {
          one: "cleanup.screenshots.group.one",
          other: "cleanup.screenshots.group.other",
        })
      : null;
  return (
    <section aria-label={title} className="rounded-xl border border-line bg-raised p-3 shadow-xs sm:p-4">
      <header className="mb-3 flex flex-wrap items-center gap-x-3 gap-y-1">
        <h2 className="text-base font-semibold text-ink first-letter:uppercase">{title}</h2>
        <span className="text-sm tabular-nums text-ink-subtle">
          {[details, formatBytes(group.total_bytes)].filter(Boolean).join(" · ")}
        </span>
        {selectableIds(group).length > 0 ? (
          <Button
            aria-label={formatMessage("cleanup.group.selectLabel", { title })}
            className="ml-auto"
            onClick={onToggleGroup}
            size="sm"
            variant="ghost"
          >
            {state === "all" ? t("cleanup.group.clear") : t("cleanup.group.selectAll")}
          </Button>
        ) : null}
      </header>
      <ul className="grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-2">
        {group.assets.map((asset) => (
          <li key={asset.id}>
            <CleanupTile
              asset={asset}
              keep={asset.id === group.keep_asset_id}
              onToggle={() => onToggleAsset(asset.id)}
              selected={selection.has(asset.id)}
              showSize={kind !== "screenshots"}
            />
          </li>
        ))}
      </ul>
    </section>
  );
}

type CleanupTileProps = {
  asset: PhotoAsset;
  keep: boolean;
  onToggle: () => void;
  selected: boolean;
  showSize: boolean;
};

function CleanupTile({ asset, keep, onToggle, selected, showSize }: CleanupTileProps) {
  const duration = asset.duration_ms ? formatDuration(asset.duration_ms / 1000) : null;
  const checkboxId = useId();
  return (
    <label
      htmlFor={checkboxId}
      className={cx(
        "group/tile relative block cursor-pointer overflow-hidden rounded-lg bg-sunken outline-offset-2",
        "has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-accent",
        selected && "ring-2 ring-danger",
      )}
      title={keep ? t("cleanup.asset.keepHint") : asset.favorite ? t("cleanup.asset.favorite") : undefined}
    >
      <img
        alt=""
        className={cx(
          "aspect-square w-full select-none object-cover transition-[opacity,transform] duration-150",
          selected && "scale-[0.96] opacity-70",
        )}
        draggable={false}
        loading="lazy"
        src={assetThumbnailUrl(asset)}
      />
      <span className="absolute top-2 left-2">
        <CheckboxBox
          aria-label={formatMessage("cleanup.asset.select", { name: asset.filename })}
          boxClassName="size-5 [&_input]:size-5"
          checked={selected}
          id={checkboxId}
          onChange={onToggle}
        />
      </span>
      <span className="pointer-events-none absolute right-1.5 bottom-1.5 left-1.5 flex flex-wrap items-end justify-end gap-1">
        {keep ? (
          <span className="mr-auto rounded-full bg-success px-2 py-0.5 text-xs font-semibold text-on-accent shadow-sm">
            {t("cleanup.asset.keep")}
          </span>
        ) : null}
        {asset.favorite ? (
          <span className="grid size-6 place-items-center rounded-full bg-raised/90 text-shu shadow-sm">
            <Heart aria-label={t("cleanup.asset.favorite")} className="size-3.5 fill-current" />
          </span>
        ) : null}
        {showSize || duration ? (
          <span className="rounded-full bg-black/60 px-2 py-0.5 text-xs font-medium tabular-nums text-white">
            {[duration, showSize ? formatBytes(asset.size_bytes) : null].filter(Boolean).join(" · ")}
          </span>
        ) : null}
      </span>
    </label>
  );
}
