import { Check, Copy, Link2, ShieldCheck, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { PublicLink, PublicLinkQuality } from "../../api/publicLinks";
import { createPublicLink, deletePublicLink, listPublicLinks, SHOWABLE_PHOTO_TYPES } from "../../api/publicLinks";
import { Button } from "../../components/Button";
import { Callout } from "../../components/Callout";
import { Dialog } from "../../components/Dialog";
import { SegmentedControl } from "../../components/SegmentedControl";
import { Spinner } from "../../components/Spinner";
import { Thumbnail } from "../../components/Thumbnail";
import { showToast } from "../../components/Toast";
import { defaultLocale, t } from "../../i18n/dictionary";
import { copyText } from "../../lib/clipboard";
import { publicLinkErrorMessage } from "./publicLinkErrors";
import { formatLinkExpiry } from "./publicLinkFormat";
import type { ListPublicLinks } from "./usePublicLinks";

export type PublicLinkTarget = {
  id: string;
  mimeType?: string | null;
  name: string;
  thumbnailUrl?: string | null;
};

export type PublicLinkApi = {
  copy?: (text: string) => Promise<boolean>;
  create?: typeof createPublicLink;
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

/** Creates (or shows the live) link anyone can open in a browser; the photo is encrypted before it leaves. */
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
  const remove = api.remove ?? deletePublicLink;
  const list = api.list ?? listPublicLinks;
  const originalShowable = SHOWABLE_PHOTO_TYPES.includes((target.mimeType ?? "").toLowerCase());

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
    list(target.id)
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
  }, [list, target.id]);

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
      const made = await create(target.id, {
        lang: defaultLocale,
        quality: originalShowable ? quality : "standard",
        ttlDays: ttl === "1" ? 1 : 7,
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
      <Button leadingIcon={<Link2 />} loading={busy === "create"} onClick={() => void createLink()} variant="primary">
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
            <p className="text-sm text-ink-muted">{t("publicLink.readyHint")}</p>
          </div>
        ) : (
          <>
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
              {t("publicLink.notice")}
            </Callout>
            {busy === "create" ? (
              <p aria-live="polite" className="text-sm text-ink-muted">
                {t("publicLink.creating")}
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
