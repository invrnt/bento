import { SendHorizontal, ThumbsUp, X } from "lucide-react";
import { type FormEvent, type KeyboardEvent, useState } from "react";
import type { SpaceComment } from "../../../api/spaceSocial";
import { maxCommentLength } from "../../../api/spaceSocial";
import { spacesApi } from "../../../api/spaces";
import { IconButton } from "../../../components/IconButton";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatMessage } from "../../../lib/format";
import { PersonAvatar } from "../PersonAvatar";
import { commentTime, likesLine, notReadingLine, visibleComments } from "./socialText";
import type { AssetSocial } from "./useAssetSocial";

export type CommentsPanelProps = {
  className?: string;
  id?: string;
  onClose: () => void;
  social: AssetSocial;
  spaceId: string;
};

/** Side panel of the viewer in a shared space: who likes the item, its comments, and the field to write one. */
export function CommentsPanel({ className, id, onClose, social, spaceId }: CommentsPanelProps) {
  const { people } = social;
  const loaded = social.social;
  const comments = loaded ? visibleComments(loaded) : [];
  const notReading = loaded ? notReadingLine(loaded, people) : null;

  return (
    <aside
      aria-label={t("social.comments")}
      className={cx("flex flex-col border-white/10 bg-media-raised text-white", className)}
      id={id}
    >
      <div className="flex items-center justify-between gap-2 px-5 pb-2 pt-4">
        <h3 className="text-md font-semibold">{t("social.comments")}</h3>
        <IconButton icon={<X />} label={t("common.close")} onClick={onClose} variant="overlay" />
      </div>
      {loaded ? (
        <p className="flex items-center gap-2 px-5 pb-3 text-sm text-white/70">
          <ThumbsUp
            aria-hidden="true"
            className={cx("size-4 shrink-0", loaded.likes.liked_by_me && "fill-accent text-accent")}
          />
          <span>{likesLine(loaded, people)}</span>
        </p>
      ) : null}
      <div className="min-h-0 flex-1 overflow-y-auto border-t border-white/10 px-5 py-3">
        {loaded && comments.length === 0 ? (
          <p className="py-6 text-center text-sm text-white/55">{t("social.comments.empty")}</p>
        ) : null}
        <ol className="grid gap-4">
          {comments.map((comment) => (
            <CommentRow comment={comment} key={comment.id} social={social} spaceId={spaceId} />
          ))}
        </ol>
      </div>
      {notReading ? <p className="border-t border-white/10 px-5 py-2 text-xs text-white/55">{notReading}</p> : null}
      {social.error ? (
        <p className="px-5 pt-2 text-sm text-danger-ink" role="alert">
          {t(social.error === "limit" ? "social.error.limit" : "social.error.other")}
        </p>
      ) : null}
      <Composer
        busy={social.busy}
        label={t("social.compose.label")}
        onSubmit={social.addComment}
        submitLabel={t("social.compose.send")}
      />
    </aside>
  );
}

function CommentRow({ comment, social, spaceId }: { comment: SpaceComment; social: AssetSocial; spaceId: string }) {
  const [editing, setEditing] = useState(false);
  const loaded = social.social;
  const me = loaded?.me_user_id;
  const name =
    comment.author_user_id === me ? t("social.you") : (social.people[comment.author_user_id] ?? t("social.someone"));
  const time = commentTime(comment.created_at);

  if (comment.deleted) {
    const by = comment.deleted_by_user_id;
    const byName = by === me ? t("social.you") : by !== null ? (social.people[by] ?? t("social.someone")) : null;
    return (
      <li className="text-sm italic text-white/45">
        {byName ? formatMessage("social.comment.deletedBy", { name: byName }) : t("social.comment.deleted")}
      </li>
    );
  }

  return (
    <li className="flex gap-3">
      <PersonAvatar name={name} size="sm" src={spacesApi.avatarUrl(spaceId, comment.author_user_id)} />
      <div className="min-w-0 flex-1">
        <p className="flex flex-wrap items-baseline gap-x-2 text-sm">
          <span className="font-semibold">{name}</span>
          {time ? <span className="text-xs tabular-nums text-white/50">{time}</span> : null}
          {comment.edited ? <span className="text-xs text-white/50">· {t("social.comment.edited")}</span> : null}
          {comment.pending ? <span className="text-xs text-white/50">· {t("social.comment.pending")}</span> : null}
        </p>
        {editing ? (
          <Composer
            busy={social.busy}
            initial={comment.text ?? ""}
            label={t("social.comment.edit")}
            onCancel={() => setEditing(false)}
            onSubmit={async (text) => {
              const saved = await social.editComment(comment.id, text);
              if (saved) setEditing(false);
              return saved;
            }}
            submitLabel={t("social.comment.save")}
          />
        ) : (
          <p className="mt-0.5 whitespace-pre-wrap break-words text-sm text-white/90">{comment.text}</p>
        )}
        {!editing && (comment.can_edit || comment.can_delete) ? (
          <div className="mt-1 flex gap-3 text-xs">
            {comment.can_edit ? (
              <button
                className="focus-ring rounded-xs text-white/55 hover:text-white"
                onClick={() => setEditing(true)}
                type="button"
              >
                {t("social.comment.edit")}
              </button>
            ) : null}
            {comment.can_delete ? (
              <button
                className="focus-ring rounded-xs text-white/55 hover:text-danger-ink"
                disabled={social.busy}
                onClick={() => void social.deleteComment(comment.id)}
                type="button"
              >
                {t("social.comment.delete")}
              </button>
            ) : null}
          </div>
        ) : null}
      </div>
    </li>
  );
}

function Composer({
  busy,
  initial = "",
  label,
  onCancel,
  onSubmit,
  submitLabel,
}: {
  busy: boolean;
  initial?: string;
  label: string;
  onCancel?: () => void;
  onSubmit: (text: string) => Promise<boolean>;
  submitLabel: string;
}) {
  const [text, setText] = useState(initial);
  const ready = text.trim().length > 0 && !busy;

  async function submit(event?: FormEvent) {
    event?.preventDefault();
    if (!ready) return;
    if ((await onSubmit(text)) && !onCancel) setText("");
  }

  function onKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    // Keys typed here are the comment's, not the viewer's shortcuts.
    event.stopPropagation();
    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      void submit();
    } else if (event.key === "Escape" && onCancel) {
      event.preventDefault();
      onCancel();
    }
  }

  return (
    <form
      className={cx("flex items-end gap-2", onCancel ? "mt-1" : "border-t border-white/10 px-4 py-3")}
      onSubmit={submit}
    >
      <textarea
        aria-label={label}
        className="focus-ring max-h-32 min-h-9 flex-1 resize-none rounded-md border border-white/15 bg-white/5 px-3 py-2 text-sm text-white placeholder:text-white/40"
        maxLength={maxCommentLength}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={onKeyDown}
        placeholder={onCancel ? undefined : t("social.compose.placeholder")}
        rows={1}
        value={text}
      />
      {onCancel ? (
        <button
          className="focus-ring rounded-xs px-1 py-2 text-xs text-white/60 hover:text-white"
          onClick={onCancel}
          type="button"
        >
          {t("social.comment.cancel")}
        </button>
      ) : null}
      <IconButton
        disabled={!ready}
        icon={<SendHorizontal />}
        label={submitLabel}
        onClick={() => void submit()}
        variant="overlay"
      />
    </form>
  );
}
