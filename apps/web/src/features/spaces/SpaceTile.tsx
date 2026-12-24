import { cx } from "../../lib/cx";
import { spaceColor, spaceInitial } from "./spaceModel";

const colors = {
  amber: "bg-space-amber text-on-space-amber",
  green: "bg-space-green text-on-space-green",
  indigo: "bg-space-indigo text-on-space-indigo",
  shu: "bg-space-shu text-on-space-shu",
} as const;

const sizes = { lg: "size-12 rounded-md text-lg", md: "size-8 rounded-sm text-base", sm: "size-5 rounded-xs text-2xs" };

/** A space's square: its initial in its color. Mi espacio is neutral. Decorative: the name goes next to it. */
export function SpaceTile({
  className,
  color,
  name,
  size = "md",
}: {
  className?: string;
  /** Null for the personal space. */
  color: string | null;
  name: string;
  size?: keyof typeof sizes;
}) {
  return (
    <span
      aria-hidden="true"
      className={cx(
        "grid shrink-0 select-none place-items-center font-semibold",
        sizes[size],
        color === null ? "bg-sunken text-ink-muted ring-1 ring-line" : colors[spaceColor(color)],
        className,
      )}
    >
      {spaceInitial(name)}
    </span>
  );
}
