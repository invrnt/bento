import { cx } from "../../lib/cx";

/** "Se guardará en Familia" in sight beside the button that adds things; `id` is for its `aria-describedby`. */
export function DestinationNote({ className, id, text }: { className?: string; id: string; text: string | null }) {
  return text ? (
    <span className={cx("text-sm text-ink-muted", className)} id={id}>
      {text}
    </span>
  ) : null;
}
