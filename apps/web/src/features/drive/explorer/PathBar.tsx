import { ChevronRight, Ellipsis, Folder, HardDrive } from "lucide-react";
import type { KeyboardEvent, ReactNode } from "react";
import { Fragment, useEffect, useId, useRef, useState } from "react";

import type { DriveBreadcrumb } from "../../../api/drive";
import { Menu } from "../../../components/Menu";
import { Tooltip } from "../../../components/Tooltip";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatMessage } from "../../../lib/format";
import { formatShortcut } from "../../../lib/shortcuts";

export type PathBarProps = {
  /** First is the root (`folder_id: null`), last is the open folder. */
  breadcrumbs: DriveBreadcrumb[];
  className?: string;
  /** Each increment enters edit mode and focuses the field (e.g. Mod+L). */
  editRequest: number;
  onNavigate: (folderId: string | null) => void;
  /** Wraps each visible crumb, e.g. in a drop zone or a context-menu target. */
  renderCrumb?: (crumb: ReactNode, item: DriveBreadcrumb, index: number) => ReactNode;
  /** Folder id for a typed path (`null` = root); rejects when the path does not exist. */
  resolvePath: (path: string) => Promise<string | null>;
};

/** More segments than this collapse the middle ones into an "…" menu. */
const maxVisibleSegments = 4;

/** "/Universidad/Contaduría Pública" for the crumbs below the root; the root alone is "/". */
export function pathFromBreadcrumbs(breadcrumbs: DriveBreadcrumb[]): string {
  return `/${breadcrumbs
    .slice(1)
    .map((crumb) => crumb.name)
    .join("/")}`;
}

export function PathBar({ breadcrumbs, className, editRequest, onNavigate, renderCrumb, resolvePath }: PathBarProps) {
  const [editing, setEditing] = useState(false);
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const requestRef = useRef(0);
  const lastEditRequestRef = useRef(editRequest);
  const errorId = useId();
  const path = pathFromBreadcrumbs(breadcrumbs);

  function startEditing() {
    requestRef.current += 1;
    setValue(path);
    setError(null);
    setEditing(true);
  }

  function stopEditing() {
    requestRef.current += 1;
    setEditing(false);
    setError(null);
  }

  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new edit request should enter edit mode
  useEffect(() => {
    if (lastEditRequestRef.current === editRequest) {
      return;
    }
    lastEditRequestRef.current = editRequest;
    if (editing) {
      inputRef.current?.focus();
      inputRef.current?.select();
    } else {
      startEditing();
    }
  }, [editRequest]);

  useEffect(() => {
    if (editing) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [editing]);

  // An answer that arrives after leaving the page (or its space) must not bring the person back.
  useEffect(
    () => () => {
      requestRef.current += 1;
    },
    [],
  );

  function submit() {
    const request = requestRef.current + 1;
    requestRef.current = request;
    const typed = value.trim() || "/";
    resolvePath(typed).then(
      (folderId) => {
        if (requestRef.current !== request) {
          return;
        }
        stopEditing();
        onNavigate(folderId);
      },
      () => {
        if (requestRef.current === request) {
          setError(t("drive.toolbar.path.notFound"));
        }
      },
    );
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Enter") {
      event.preventDefault();
      submit();
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      stopEditing();
    }
  }

  const lastIndex = breadcrumbs.length - 1;
  const collapsed = breadcrumbs.length > maxVisibleSegments;
  // Root, the "…" menu, then the parent and the open folder.
  const hidden = collapsed ? breadcrumbs.slice(1, lastIndex - 1) : [];
  const visible = breadcrumbs
    .map((item, index) => ({ index, item }))
    .filter(({ index }) => !collapsed || index === 0 || index >= lastIndex - 1);

  function crumbNode(item: DriveBreadcrumb, index: number) {
    const root = index === 0;
    const iconOnly = root && lastIndex > 0;
    const content = (
      <>
        {root ? <HardDrive aria-hidden="true" /> : null}
        {iconOnly ? null : <span className="truncate">{item.name}</span>}
      </>
    );
    const node =
      index === lastIndex ? (
        <span
          aria-current="page"
          className="inline-flex h-7 min-w-0 items-center gap-1.5 px-1.5 font-medium text-ink [&_svg]:size-4 [&_svg]:shrink-0"
        >
          {content}
        </span>
      ) : (
        <button
          aria-label={iconOnly ? item.name : undefined}
          className="focus-ring inline-flex h-7 min-w-0 items-center gap-1.5 rounded-xs px-1.5 transition-colors duration-150 hover:bg-hover hover:text-ink [&_svg]:size-4 [&_svg]:shrink-0"
          onClick={() => onNavigate(item.folder_id)}
          title={iconOnly ? item.name : undefined}
          type="button"
        >
          {content}
        </button>
      );
    return renderCrumb ? renderCrumb(node, item, index) : node;
  }

  return (
    <nav aria-label={t("drive.toolbar.path.label")} className={cx("relative min-w-0", className)}>
      {editing ? (
        <>
          <input
            aria-describedby={error ? errorId : undefined}
            aria-invalid={error ? true : undefined}
            aria-label={t("drive.toolbar.path.input")}
            autoCapitalize="off"
            autoComplete="off"
            className="field px-3"
            onBlur={stopEditing}
            onChange={(event) => {
              setValue(event.currentTarget.value);
              setError(null);
            }}
            onKeyDown={onKeyDown}
            ref={inputRef}
            spellCheck={false}
            type="text"
            value={value}
          />
          {error ? (
            <p
              className="absolute top-[calc(100%+4px)] left-0 z-20 rounded-sm border border-line bg-raised px-2 py-1 text-xs font-medium text-danger-ink shadow-md"
              id={errorId}
              role="alert"
            >
              {error}
            </p>
          ) : null}
        </>
      ) : (
        <div className="flex h-9 min-w-0 items-center rounded-md border border-line bg-sunken pr-0.5 pl-1 text-base text-ink-muted">
          <ol className="flex min-w-0 shrink items-center gap-0.5">
            {visible.map(({ index, item }, position) => (
              <Fragment key={item.folder_id ?? "root"}>
                {position > 0 ? (
                  <li aria-hidden="true" className="flex shrink-0 text-ink-subtle">
                    <ChevronRight className="size-3.5" />
                  </li>
                ) : null}
                {collapsed && position === 1 ? (
                  <>
                    <li className="flex shrink-0">
                      <Menu
                        align="start"
                        items={hidden.map((crumb) => ({
                          icon: <Folder />,
                          id: crumb.folder_id ?? "root",
                          label: crumb.name,
                          onSelect: () => onNavigate(crumb.folder_id),
                        }))}
                        label={t("drive.toolbar.path.more")}
                        trigger={<Ellipsis aria-hidden="true" />}
                        triggerClassName="h-7 min-w-7 rounded-xs"
                        triggerVariant="ghost"
                      />
                    </li>
                    <li aria-hidden="true" className="flex shrink-0 text-ink-subtle">
                      <ChevronRight className="size-3.5" />
                    </li>
                  </>
                ) : null}
                <li className={cx("flex min-w-0 items-center", index === lastIndex ? "shrink" : "shrink-[2]")}>
                  {crumbNode(item, index)}
                </li>
              </Fragment>
            ))}
          </ol>
          <Tooltip
            className="h-full min-w-6 flex-1"
            label={formatMessage("drive.toolbar.withShortcut", {
              label: t("drive.toolbar.path.edit"),
              shortcut: formatShortcut("Mod+L"),
            })}
            side="bottom"
          >
            <button
              aria-label={t("drive.toolbar.path.edit")}
              className="focus-ring h-full w-full cursor-text rounded-r-md"
              onClick={startEditing}
              type="button"
            />
          </Tooltip>
        </div>
      )}
    </nav>
  );
}
