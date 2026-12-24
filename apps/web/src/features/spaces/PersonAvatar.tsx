import { useState } from "react";
import { cx } from "../../lib/cx";
import { initials } from "../account/AccountAvatar";

const sizes = { lg: "size-14 text-lg", md: "size-10 text-base", sm: "size-8 text-sm", xs: "size-5 text-[0.5rem]" };

/** The Telegram photo of someone in a space (`spacesApi.avatarUrl`), or their initials. Decorative. */
export function PersonAvatar({
  className,
  name,
  size = "md",
  src,
}: {
  className?: string;
  name: string;
  size?: keyof typeof sizes;
  src: string;
}) {
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  return (
    <span
      aria-hidden="true"
      className={cx(
        "relative grid shrink-0 place-items-center overflow-hidden rounded-full bg-accent-soft font-semibold text-accent-ink",
        sizes[size],
        className,
      )}
    >
      <span>{initials(name)}</span>
      {failedSrc === src ? null : (
        <img
          alt=""
          className="absolute inset-0 size-full object-cover"
          decoding="async"
          onError={() => setFailedSrc(src)}
          src={src}
        />
      )}
    </span>
  );
}
