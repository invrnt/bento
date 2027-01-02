import { Check, Copy, Film, Images, Link2, ShieldCheck, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { PublicLink, PublicLinkKind, PublicLinkQuality } from "../../api/publicLinks";
import {
  createAlbumPublicLink,
  createPublicLink,
  deletePublicLink,
  listPublicLinks,
  MAX_ALBUM_LINK_ITEMS,
  SHOWABLE_PHOTO_TYPES,
} from "../../api/publicLinks";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { SegmentedControl } from "../../components/SegmentedControl";
import { Spinner } from "../../components/Spinner";
import { Thumbnail } from "../../components/Thumbnail";
import { showToast } from "../../components/Toast";
import { defaultLocale, t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { formatPlural } from "../../lib/format";
import { publicLinkErrorMessage } from "./publicLinkErrors";
import { formatLinkExpiry } from "./publicLinkFormat";
import type { ListPublicLinks } from "./usePublicLinks";

export type PublicLinkTarget = {
  /** The photo or video; for an album, the album (or a key for a selection). */
  id: string;
  /** `photo` when left out. */
  kind?: PublicLinkKind;
  mimeType?: string | null;
  name: string;
  thumbnailUrl?: string | null;
  /** An album or selection: its photos and videos, in order. */
  assetIds?: string[];
  /** The album they come from; a selection has none. */
  albumId?: string | null;
  photos?: number;
  videos?: number;
};

export type PublicLinkApi = {
  copy?: (text: string) => Promise<boolean>;
  create?: typeof createPublicLink;
  createAlbum?: typeof createAlbumPublicLink;
  remove?: (linkId: string) => Promise<unknown>;
  list?: ListPublicLinks;
};

export type PublicLinkDialogProps = {
  api?: PublicLinkApi;
  onClose: () => void;
  /** The photo to share; `null` keeps the dialog closed. */
  target: PublicLinkTarget | null;
};

type TtlChoice = "1" | "7";

/**
 * Creates (or shows the live) link anyone can open in a browser, for a photo, a video or an album; everything is
 * encrypted before it leaves.
 */
export function PublicLinkDialog({ api, onClose, target }: PublicLinkDialogProps) {
  if (!target) return null;
  return <PublicLinkBody api={api} key={target.id} onClose={onClose} target={target} />;
}

function PublicLinkBody({
  api = {},
  onClose,
  target,
}: {
  api?: PublicLinkApi;
  onClose: () => void;
  target: PublicLinkTarget;
}) {
  const copy = api.copy ?? copyText;
  const create = api.create ?? createPublicLink;
  const createAlbum = api.createAlbum ?? createAlbumPublicLink;
  const remove = api.remove ?? deletePublicLink;
  const list = api.list ?? listPublicLinks;
  const kind: PublicLinkKind = target.kind ?? "photo";
  const originalShowable = kind === "photo" && SHOWABLE_PHOTO_TYPES.includes((target.mimeType ?? "").toLowerCase());
  const itemCount = target.assetIds?.length ?? 0;
  const tooMany = kind === "album" && itemCount > MAX_ALBUM_LINK_ITEMS;

  const [loading, setLoading] = useState(true);
  const [link, setLink] = useState<PublicLink | null>(null);
  const [quality, setQuality] = useState<PublicLinkQuality>("standard");
  const [ttl, setTtl] = useState<TtlChoice>("7");
  const [busy, setBusy] = useState<"create" | "delete" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const left = useRef(false);

  useEffect(() => {
    let live = true;
    // A selection has no album to look links up by: it always makes a new one.
    if (kind === "album" && !target.albumId) {
      setLoading(false);
      return () => {
        left.current = true;
      };
    }
    const lookup = kind === "album" ? list(undefined, undefined, target.albumId ?? undefined) : list(target.id);
    lookup
      .then((links) => {
        if (live) setLink(links.items[0] ?? null);
      })
      .catch(() => undefined)
      .finally(() => {
        if (live) setLoading(false);
      });
    return () => {
      live = false;
      left.current = true;
    };
  }, [kind, list, target.albumId, target.id]);

  async function copyLink(url: string, created: boolean) {
    const ok = await copy(url);
    if (ok) {
      setCopied(true);
      showToast({
        icon: <Check />,
        message: t(created ? "publicLink.createdCopied" : "publicLink.copied"),
        tone: "success",
      });
    } else if (!created) {
      showToast({ message: t("publicLink.copyFailed"), tone: "danger" });
    }
  }

  async function createLink() {
    setBusy("create");
    setError(null);
    try {
      const ttlDays = ttl === "1" ? 1 : 7;
      const made =
        kind === "album"
          ? await createAlbum({
              albumId: target.albumId,
              assetIds: target.assetIds ?? [],
              lang: defaultLocale,
              title: target.albumId ? target.name : null,
              ttlDays,
            })
          : await create(target.id, {
              lang: defaultLocale,
              quality: originalShowable ? quality : "standard",
              ttlDays,
            });
      if (left.current) return;
      setLink(made);
      setBusy(null);
      await copyLink(made.url, true);
    } catch (caught) {
      if (left.current) return;
      setError(publicLinkErrorMessage(caught));
      setBusy(null);
    }
  }

  async function deleteLink() {
    if (!link) return;
    if (!confirmDelete) {
      setConfirmDelete(true);
      return;
    }
    setBusy("delete");
    setError(null);
    try {
      await remove(link.id);
      showToast({ icon: <Trash2 />, message: t("publicLink.deleted"), tone: "neutral" });
      onClose();
    } catch {
      if (left.current) return;
      setError(t("publicLink.error.deleteFailed"));
      setBusy(null);
      setConfirmDelete(false);
    }
  }

  const ready = link !== null;
  const actions = loading ? null : ready ? (
    <>
      <Button
        className="sm:mr-auto"
        leadingIcon={<Trash2 />}
        loading={busy === "delete"}
        onClick={() => void deleteLink()}
        variant={confirmDelete ? "danger" : "danger-ghost"}
      >
        {confirmDelete ? t("publicLink.deleteConfirm") : t("publicLink.delete")}
      </Button>
      <Button onClick={onClose} variant="primary">
        {t("publicLink.done")}
      </Button>
    </>
  ) : (
    <>
      <Button onClick={onClose} variant="ghost">
        {t("publicLink.cancel")}
      </Button>
      <Button
        disabled={tooMany}
        leadingIcon={<Link2 />}
        loading={busy === "create"}
        onClick={() => void createLink()}
        variant="primary"
      >
        {t("publicLink.create")}
      </Button>
    </>
  );

  return (
    <Dialog
      actions={actions}
      icon={<Link2 />}
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      open
      title={t("publicLink.title")}
    >
      <div className="grid gap-4">
        <div className="flex items-center gap-3">
          <div className="size-14 shrink-0">
            <Thumbnail className="rounded-lg" src={target.thumbnailUrl ?? undefined} />
          </div>
          <div className="min-w-0">
            <p className="truncate font-medium text-ink" title={target.name}>
              {target.name}
            </p>
            {link ? (
              <p className="text-sm text-ink-muted" data-testid="public-link-expiry">
                {formatLinkExpiry(link.expires_at)}
              </p>
            ) : kind === "album" ? (
              <p className="text-sm text-ink-muted" data-testid="public-link-count">
                {target.photos === undefined && target.videos === undefined
                  ? formatPlural(itemCount, {
                      one: "publicLink.count.items.one",
                      other: "publicLink.count.items.other",
                    })
                  : albumCount(target.photos ?? 0, target.videos ?? 0)}
              </p>
            ) : null}
          </div>
        </div>

        {loading ? (
          <div className="grid place-items-center py-6">
            <Spinner />
          </div>
        ) : ready ? (
          <div className="grid gap-1.5">
            <label className="text-sm font-medium text-ink" htmlFor="public-link-url">
              {t("publicLink.linkLabel")}
            </label>
            <div className="flex gap-2">
              <input
                className="min-w-0 flex-1 rounded-md border border-line bg-sunken px-3 py-2 font-mono text-sm text-ink"
                id="public-link-url"
                onFocus={(event) => event.currentTarget.select()}
                readOnly
                spellCheck={false}
                value={link.url}
              />
              <Button
                aria-live="polite"
                leadingIcon={copied ? <Check /> : <Copy />}
                onClick={() => void copyLink(link.url, false)}
              >
                {copied ? t("publicLink.copiedShort") : t("publicLink.copy")}
              </Button>
            </div>
            <p className="text-sm text-ink-muted">
              {t(
                kind === "video"
                  ? "publicLink.readyHintVideo"
                  : kind === "album"
                    ? "publicLink.readyHintAlbum"
                    : "publicLink.readyHint",
              )}
            </p>
          </div>
        ) : (
          <>
            {kind === "photo" ? (
              <div className="grid gap-1.5">
                <span className="text-sm font-medium text-ink">{t("publicLink.quality.label")}</span>
                <SegmentedControl<PublicLinkQuality>
                  ariaLabel={t("publicLink.quality.label")}
                  onChange={setQuality}
                  options={
                    originalShowable
                      ? [
                          { label: t("publicLink.quality.standard"), value: "standard" },
                          { label: t("publicLink.quality.original"), value: "original" },
                        ]
                      : [{ label: t("publicLink.quality.standard"), value: "standard" }]
                  }
                  stretch
                  value={originalShowable ? quality : "standard"}
                />
                <p className="text-sm text-ink-muted">
                  {!originalShowable
                    ? t("publicLink.quality.originalUnsupported")
                    : quality === "original"
                      ? t("publicLink.quality.originalHint")
                      : t("publicLink.quality.standardHint")}
                </p>
              </div>
            ) : (
              <p className="flex items-start gap-2 text-sm text-ink-muted">
                <span aria-hidden="true" className="mt-0.5 shrink-0 [&>svg]:size-4">
                  {kind === "video" ? <Film /> : <Images />}
                </span>
                {t(kind === "video" ? "publicLink.video.hint" : "publicLink.album.hint")}
              </p>
            )}
            <div className="grid gap-1.5">
              <span className="text-sm font-medium text-ink">{t("publicLink.ttl.label")}</span>
              <SegmentedControl<TtlChoice>
                ariaLabel={t("publicLink.ttl.label")}
                onChange={setTtl}
                options={[
                  { label: t("publicLink.ttl.1"), value: "1" },
                  { label: t("publicLink.ttl.7"), value: "7" },
                ]}
                stretch
                value={ttl}
              />
            </div>
            <Callout icon={<ShieldCheck />} tone="info">
              {t(
                kind === "video"
                  ? "publicLink.noticeVideo"
                  : kind === "album"
                    ? "publicLink.noticeAlbum"
                    : "publicLink.notice",
              )}
            </Callout>
            {tooMany ? (
              <Callout role="alert" tone="warning">
                {t("publicLink.tooManyItems")}
              </Callout>
            ) : null}
            {busy === "create" ? (
              <p aria-live="polite" className="text-sm text-ink-muted">
                {t(
                  kind === "video"
                    ? "publicLink.creatingVideo"
                    : kind === "album"
                      ? "publicLink.creatingAlbum"
                      : "publicLink.creating",
                )}
              </p>
            ) : null}
          </>
        )}

        {error ? (
          <Callout role="alert" tone="danger">
            {error}
          </Callout>
        ) : null}
      </div>
    </Dialog>
  );
}

/** "12 fotos · 3 videos", leaving out a kind there is none of. */
function albumCount(photos: number, videos: number): string {
  const parts: string[] = [];
  if (photos > 0)
    parts.push(formatPlural(photos, { one: "publicLink.count.photos.one", other: "publicLink.count.photos.other" }));
  if (videos > 0)
    parts.push(formatPlural(videos, { one: "publicLink.count.videos.one", other: "publicLink.count.videos.other" }));
  return parts.join(" · ");
}
