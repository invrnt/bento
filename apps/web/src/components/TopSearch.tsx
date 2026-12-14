import { Search, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";

import { t } from "../i18n/dictionary";
import { IconButton } from "./IconButton";
import { Kbd } from "./Kbd";

export type TopSearchProps = {
  /** Where a submit searches: all of Bento, or the Photos grid while Photos is open. */
  context?: "everything" | "photos";
  onSubmit: (query: string) => void;
  /** The query whose results are on screen; the box shows it (after a reload or Back too). */
  query?: string;
};

/** The app's one search box: results open in the page (`/search`, or the Photos grid from Photos). */
export function TopSearch({ context = "everything", onSubmit, query = "" }: TopSearchProps) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const [value, setValue] = useState(query);
  const shortcut = isApplePlatform() ? t("search.shortcutMac") : t("search.shortcut");
  const label = t(context === "photos" ? "search.labelPhotos" : "search.label");

  useEffect(() => {
    setValue(query);
  }, [query]);

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        inputRef.current?.focus();
        inputRef.current?.select();
      }
    }

    document.addEventListener("keydown", onKeyDown);

    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);

  function clear() {
    setValue("");
    // Photos shows the results in place of its timeline, so clearing the box brings the timeline back. The results
    // page stays as it is until another search.
    if (query && context === "photos") {
      onSubmit("");
    }
    inputRef.current?.focus();
  }

  return (
    // biome-ignore lint/a11y/useSemanticElements: ARIA role on a styled/virtualized div; the native element would change layout, default styles or virtualization
    <form
      aria-label={label}
      className="relative flex w-full min-w-0 max-w-xl flex-1 items-center"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit(value);
      }}
      role="search"
    >
      <Search aria-hidden="true" className="pointer-events-none absolute left-3 size-4 text-ink-subtle" />
      <input
        aria-label={label}
        className="peer h-9 w-full rounded-md border border-transparent bg-subtle pl-9 pr-3 text-base sm:pr-16 text-ink outline-none transition-[background-color,border-color,box-shadow] duration-150 placeholder:text-ink-subtle hover:border-line focus:border-accent focus:bg-raised focus:shadow-[0_0_0_3px_color-mix(in_oklab,var(--color-focus)_22%,transparent)] [&::-webkit-search-cancel-button]:hidden"
        name="q"
        onChange={(event) => setValue(event.currentTarget.value)}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            if (value) {
              setValue("");
            } else {
              event.currentTarget.blur();
            }
          }
        }}
        placeholder={t(context === "photos" ? "search.placeholderPhotos" : "search.placeholder")}
        ref={inputRef}
        type="search"
        value={value}
      />
      {value ? (
        <span className="absolute right-1.5 flex">
          <IconButton icon={<X />} label={t("search.clear")} onClick={clear} size="sm" />
        </span>
      ) : (
        <span className="pointer-events-none absolute right-2.5 hidden peer-focus:opacity-0 sm:flex">
          <Kbd>{shortcut}</Kbd>
        </span>
      )}
    </form>
  );
}

function isApplePlatform(): boolean {
  return typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.userAgent);
}
