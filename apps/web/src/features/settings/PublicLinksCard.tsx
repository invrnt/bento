import { Check, Copy, Link2, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { assetThumbnailUrl } from "../../api/photos";
import type { PublicLink } from "../../api/publicLinks";
import { deletePublicLink, listPublicLinks } from "../../api/publicLinks";
import { Button } from "../../components/Button";
import { IconButton } from "../../components/IconButton";
import { Thumbnail } from "../../components/Thumbnail";
import { showToast } from "../../components/Toast";
import { t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { formatPlural } from "../../lib/format";
import { formatLinkExpiry } from "../share/publicLinkFormat";
import type { ListPublicLinks } from "../share/usePublicLinks";
import { SettingsCard } from "./SettingsCard";

export type PublicLinksCardApi = {
  copy?: (text: string) => Promise<boolean>;
  list?: ListPublicLinks;
  remove?: (linkId: string) => Promise<unknown>;
};

type State = { kind: "loading" } | { kind: "failed" } | { kind: "ready"; available: boolean; items: PublicLink[] };

/** Ajustes › General › Enlaces públicos: the live links this device made, to copy again or delete early. */
export function PublicLinksCard({ api = {} }: { api?: PublicLinksCardApi }) {
  const list = api.list ?? listPublicLinks;
  const remove = api.remove ?? deletePublicLink;
  const copy = api.copy ?? copyText;
  const [state, setState] = useState<State>({ kind: "loading" });
  const [pending, setPending] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const load = useCallback(() => {
    list()
      .then((links) => setState({ available: links.available, items: links.items, kind: "ready" }))
      .catch(() => setState({ kind: "failed" }));
  }, [list]);

  useEffect(load, [load]);

  if (state.kind === "loading" || (state.kind === "ready" && !state.available)) {
    return null;
  }

  async function copyLink(link: PublicLink) {
    if (await copy(link.url)) {
      setCopiedId(link.id);
      showToast({ icon: <Check />, message: t("publicLink.copied"), tone: "success" });
    } else {
      showToast({ message: t("publicLink.copyFailed"), tone: "danger" });
    }
  }

  async function deleteLink(link: PublicLink) {
    if (confirming !== link.id) {
      setConfirming(link.id);
      return;
    }
    setPending(link.id);
    try {
      await remove(link.id);
      setState((current) =>
        current.kind === "ready" ? { ...current, items: current.items.filter((item) => item.id !== link.id) } : current,
      );
      showToast({ icon: <Trash2 />, message: t("publicLink.deleted"), tone: "neutral" });
    } catch {
      showToast({ message: t("publicLink.error.deleteFailed"), tone: "danger" });
    } finally {
      setPending(null);
      setConfirming(null);
    }
  }

  return (
    <SettingsCard description={t("publicLinks.body")} icon={<Link2 />} id="public-links" title={t("publicLinks.title")}>
      {state.kind === "failed" ? (
        <p className="px-5 py-4 text-sm text-ink-muted">{t("publicLinks.failed")}</p>
      ) : state.items.length === 0 ? (
        <p className="px-5 py-4 text-sm text-ink-muted">{t("publicLinks.empty")}</p>
      ) : (
        <ul aria-label={t("publicLinks.title")} className="divide-y divide-line">
          {state.items.map((link) => (
            <li className="flex items-center gap-3 px-5 py-3" key={link.id}>
              <div className="size-10 shrink-0">
                <Thumbnail
                  alt=""
                  src={assetThumbnailUrl({ id: link.asset_id, thumbnail_etag: null, thumbnail_url: null }, 256)}
                />
              </div>
              <div className="min-w-0 flex-1">
                <p className="truncate text-sm font-medium text-ink" title={link.filename}>
                  {link.filename}
                </p>
                <p className="truncate text-xs text-ink-muted">
                  {link.kind === "album"
                    ? `${t("publicLinks.kind.album")} · ${formatPlural(link.asset_ids.length, { one: "publicLink.count.items.one", other: "publicLink.count.items.other" })}`
                    : link.kind === "video"
                      ? t("publicLinks.kind.video")
                      : t(
                          link.quality === "original" ? "publicLinks.quality.original" : "publicLinks.quality.standard",
                        )}
                  {" · "}
                  {formatLinkExpiry(link.expires_at)}
                </p>
              </div>
              {confirming === link.id ? (
                <Button
                  autoFocus
                  loading={pending === link.id}
                  onBlur={() => {
                    if (pending !== link.id) setConfirming(null);
                  }}
                  onClick={() => void deleteLink(link)}
                  size="sm"
                  variant="danger"
                >
                  {t("publicLink.deleteConfirm")}
                </Button>
              ) : (
                <>
                  <IconButton
                    icon={copiedId === link.id ? <Check /> : <Copy />}
                    label={t("publicLink.copy")}
                    onClick={() => void copyLink(link)}
                  />
                  <IconButton icon={<Trash2 />} label={t("publicLink.delete")} onClick={() => void deleteLink(link)} />
                </>
              )}
            </li>
          ))}
        </ul>
      )}
    </SettingsCard>
  );
}
