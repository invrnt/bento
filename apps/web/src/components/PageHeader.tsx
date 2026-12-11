import type { ReactNode } from "react";

import { cx } from "../lib/cx";

export type PageHeaderProps = {
  actions?: ReactNode;
  children?: ReactNode;
  className?: string;
  description?: ReactNode;
  eyebrow?: ReactNode;
  title: ReactNode;
  titleId?: string;
  /**
   * `toolbar` packs everything into one wrapping row (smaller title, `children` inline next to it, `actions` at the
   * end) for pages whose content should start as high as possible. Defaults to the stacked `page` layout.
   */
  variant?: "page" | "toolbar";
};

/** One header per page: title, optional context line, primary actions and an optional toolbar row. */
export function PageHeader({
  actions,
  children,
  className,
  description,
  eyebrow,
  title,
  titleId,
  variant = "page",
}: PageHeaderProps) {
  if (variant === "toolbar") {
    return (
      <header className={cx("flex flex-wrap items-center gap-x-4 gap-y-2", className)}>
        <div className="min-w-0 max-w-full">
          {eyebrow ? <div className="text-sm font-medium text-ink-muted">{eyebrow}</div> : null}
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
            <h1 className="min-w-0 truncate text-xl font-semibold tracking-tight text-ink" id={titleId}>
              {title}
            </h1>
            {/* `contents`: a visually hidden description adds no gap; a visible one still flows next to the title. */}
            {description ? <div className="contents text-sm text-ink-muted">{description}</div> : null}
          </div>
        </div>
        {children ? <div className="flex min-w-0 flex-1 basis-80 items-center">{children}</div> : null}
        {actions ? <div className="ml-auto flex max-w-full flex-wrap items-center gap-2">{actions}</div> : null}
      </header>
    );
  }

  return (
    <header className={cx("grid gap-4", className)}>
      <div className="flex flex-wrap items-end justify-between gap-x-6 gap-y-3">
        <div className="min-w-0">
          {eyebrow ? <div className="mb-1 text-sm font-medium text-ink-muted">{eyebrow}</div> : null}
          <h1 className="truncate text-2xl font-semibold tracking-tighter text-ink" id={titleId}>
            {title}
          </h1>
          {description ? <div className="mt-1 max-w-2xl text-base text-ink-muted">{description}</div> : null}
        </div>
        {actions ? <div className="flex flex-wrap items-center gap-2">{actions}</div> : null}
      </div>
      {children}
    </header>
  );
}
