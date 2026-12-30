import { MessageCircle, ThumbsUp } from "lucide-react";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatNumber, formatPlural } from "../../../lib/format";
import { visibleComments } from "./socialText";
import type { AssetSocial } from "./useAssetSocial";

const pill =
  "focus-ring inline-flex h-10 items-center gap-2 rounded-full border border-white/10 bg-black/45 px-4 text-sm font-medium text-white backdrop-blur-md transition-colors duration-150 hover:bg-white/15 disabled:opacity-60";

/** Under the photo in a shared space: "Me gusta" with its count, and the comments with theirs. */
export function SocialBar({
  commentsId,
  commentsOpen,
  onToggleComments,
  social,
}: {
  commentsId: string;
  commentsOpen: boolean;
  onToggleComments: () => void;
  social: AssetSocial;
}) {
  const loaded = social.social;
  const liked = loaded?.likes.liked_by_me ?? false;
  const likes = loaded?.likes.count ?? 0;
  const comments = loaded ? visibleComments(loaded).filter((comment) => !comment.deleted).length : 0;
  return (
    <div className="flex items-center gap-2">
      <button
        aria-label={`${t(liked ? "social.like.undo" : "social.like")}${likes > 0 ? ` · ${formatNumber(likes)}` : ""}`}
        aria-pressed={liked}
        className={pill}
        disabled={!loaded || social.busy}
        onClick={() => void social.toggleLike()}
        type="button"
      >
        <ThumbsUp aria-hidden="true" className={cx("size-4", liked && "fill-accent text-accent")} />
        <span>{likes > 0 ? formatNumber(likes) : t("social.like")}</span>
      </button>
      <button
        aria-controls={commentsOpen ? commentsId : undefined}
        aria-expanded={commentsOpen}
        aria-label={
          comments > 0
            ? formatPlural(comments, { one: "social.comments.count.one", other: "social.comments.count.other" })
            : t("social.comments")
        }
        className={cx(pill, commentsOpen && "bg-white/15")}
        disabled={!loaded}
        onClick={onToggleComments}
        type="button"
      >
        <MessageCircle aria-hidden="true" className="size-4" />
        <span>{comments > 0 ? formatNumber(comments) : t("social.comments")}</span>
      </button>
    </div>
  );
}
