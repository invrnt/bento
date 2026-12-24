import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { safetyEmojiName } from "./safetyEmojis";

/** The ten emojis two people compare, in two rows, each with its name to say it aloud. */
export function SafetyEmojis({ className, emojis }: { className?: string; emojis: string[] }) {
  return (
    <ol aria-label={t("safety.label")} className={cx("grid grid-cols-5 gap-1.5 sm:gap-2", className)}>
      {emojis.map((emoji, index) => (
        <li
          className="grid min-w-0 justify-items-center gap-1 rounded-md border border-line bg-subtle px-0.5 py-2"
          // biome-ignore lint/suspicious/noArrayIndexKey: an emoji can repeat; the order never changes
          key={`${emoji}-${index}`}
        >
          <span aria-hidden="true" className="text-2xl leading-none">
            {emoji}
          </span>
          <span className="max-w-full break-words text-center text-2xs leading-tight text-ink-muted">
            {safetyEmojiName(emoji)}
          </span>
        </li>
      ))}
    </ol>
  );
}
