import {
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Check,
  ChevronDown,
  CornerDownLeft,
  LayoutGrid,
  List,
  PanelRight,
  Search,
  X,
} from "lucide-react";
import type { ReactNode, Ref } from "react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

import type { DriveBreadcrumb } from "../../../api/drive";
import { IconButton } from "../../../components/IconButton";
import { Input } from "../../../components/Input";
import { Menu } from "../../../components/Menu";
import { SegmentedControl } from "../../../components/SegmentedControl";
import type { MessageKey } from "../../../i18n/dictionary";
import { t } from "../../../i18n/dictionary";
import { cx } from "../../../lib/cx";
import { formatMessage } from "../../../lib/format";
import { formatShortcut } from "../../../lib/shortcuts";
import { PathBar } from "./PathBar";
import { SortMenu } from "./SortMenu";
import type { DriveLayout, DriveSortState, SearchScope } from "./types";

export type DriveToolbarSearch = {
  inputRef?: Ref<HTMLInputElement>;
  onClear: () => void;
  onQueryChange: (value: string) => void;
  onScopeChange: (scope: SearchScope) => void;
  onSubmit: () => void;
  query: string;
  scope: SearchScope;
  /** Search results are on screen. */
  showing: boolean;
};

export type DriveToolbarHistory = {
  back: () => void;
  canBack: boolean;
  canForward: boolean;
  forward: () => void;
};

export type DriveToolbarProps = {
  /** First is the root (`folder_id: null`). */
  breadcrumbs: DriveBreadcrumb[];
  canGoUp: boolean;
  currentFolderId: string | null;
  detailsOpen: boolean;
  history: DriveToolbarHistory;
  layout: DriveLayout;
  onDetailsToggle: () => void;
  onLayoutChange: (layout: DriveLayout) => void;
  onNavigate: (folderId: string | null) => void;
  onSortChange: (sort: DriveSortState) => void;
  onUp: () => void;
  /** Each increment puts the path bar in edit mode and focuses it. */
  pathEditRequest: number;
  renderCrumb?: (crumb: ReactNode, item: DriveBreadcrumb, index: number) => ReactNode;
  resolvePath: (path: string) => Promise<string | null>;
  search: DriveToolbarSearch;
  sort: DriveSortState;
};

function withShortcut(label: MessageKey, shortcut: string): string {
  return formatMessage("drive.toolbar.withShortcut", { label: t(label), shortcut: formatShortcut(shortcut) });
}

export function DriveToolbar({
  breadcrumbs,
  canGoUp,
  detailsOpen,
  history,
  layout,
  onDetailsToggle,
  onLayoutChange,
  onNavigate,
  onSortChange,
  onUp,
  pathEditRequest,
  renderCrumb,
  resolvePath,
  search,
  sort,
}: DriveToolbarProps) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      <div className="flex shrink-0 items-center gap-0.5">
        <IconButton
          aria-keyshortcuts="Alt+ArrowLeft"
          aria-label={t("drive.toolbar.back")}
          disabled={!history.canBack}
          icon={<ArrowLeft />}
          label={withShortcut("drive.toolbar.back", "Alt+ArrowLeft")}
          onClick={history.back}
          tooltipSide="bottom"
        />
        <IconButton
          aria-keyshortcuts="Alt+ArrowRight"
          aria-label={t("drive.toolbar.forward")}
          disabled={!history.canForward}
          icon={<ArrowRight />}
          label={withShortcut("drive.toolbar.forward", "Alt+ArrowRight")}
          onClick={history.forward}
          tooltipSide="bottom"
        />
        <IconButton
          aria-keyshortcuts="Alt+ArrowUp"
          aria-label={t("drive.toolbar.up")}
          disabled={!canGoUp}
          icon={<ArrowUp />}
          label={withShortcut("drive.toolbar.up", "Alt+ArrowUp")}
          onClick={onUp}
          tooltipSide="bottom"
        />
      </div>
      <PathBar
        breadcrumbs={breadcrumbs}
        className="flex-1 basis-[calc(100%-7.5rem)] lg:basis-0"
        editRequest={pathEditRequest}
        onNavigate={onNavigate}
        renderCrumb={renderCrumb}
        resolvePath={resolvePath}
      />
      <ToolbarSearch search={search} />
      <DriveViewControls
        className="ml-auto"
        details={{ onToggle: onDetailsToggle, open: detailsOpen }}
        layout={layout}
        onLayoutChange={onLayoutChange}
        sorting={{ onChange: onSortChange, sort }}
      />
    </div>
  );
}

export type DriveViewControlsProps = {
  className?: string;
  /** The details pane toggle; left out where there is no pane (the search results page). */
  details?: { onToggle: () => void; open: boolean };
  layout: DriveLayout;
  onLayoutChange: (layout: DriveLayout) => void;
  /** The sort menu; left out where the listing keeps another order (search results, by relevance). */
  sorting?: { onChange: (sort: DriveSortState) => void; sort: DriveSortState };
};

/** Sort, grid or list, and the details pane: the view controls of the explorer and of the search results. */
export function DriveViewControls({ className, details, layout, onLayoutChange, sorting }: DriveViewControlsProps) {
  return (
    <div className={cx("flex shrink-0 items-center gap-1.5", className)}>
      {sorting ? <SortMenu onSortChange={sorting.onChange} sort={sorting.sort} /> : null}
      <SegmentedControl
        ariaLabel={t("drive.toolbar.layout.label")}
        iconOnly
        onChange={onLayoutChange}
        options={[
          { icon: <LayoutGrid />, label: t("drive.toolbar.layout.grid"), value: "grid" },
          { icon: <List />, label: t("drive.toolbar.layout.list"), value: "list" },
        ]}
        size="sm"
        value={layout}
      />
      {details ? (
        <IconButton
          aria-keyshortcuts="Alt+P"
          aria-label={t("drive.toolbar.details")}
          aria-pressed={details.open}
          className="aria-pressed:bg-accent-soft aria-pressed:text-accent-ink"
          icon={<PanelRight />}
          label={withShortcut("drive.toolbar.details", "Alt+P")}
          onClick={details.onToggle}
          tooltipAlign="end"
          tooltipSide="bottom"
        />
      ) : null}
    </div>
  );
}

const scopeLabels: Record<SearchScope, MessageKey> = {
  everywhere: "drive.toolbar.search.scope.everywhere",
  folder: "drive.toolbar.search.scope.folder",
};

function ToolbarSearch({ search }: { search: DriveToolbarSearch }) {
  const { inputRef, onClear, onQueryChange, onScopeChange, onSubmit, query, scope, showing } = search;
  const [submitted, setSubmitted] = useState<string | null>(null);
  const trailingRef = useRef<HTMLSpanElement | null>(null);
  const [trailingWidth, setTrailingWidth] = useState(0);
  const trimmed = query.trim();
  const canSubmit = trimmed !== "" && (!showing || trimmed !== submitted);

  useEffect(() => {
    if (!showing) {
      setSubmitted(null);
    }
  }, [showing]);

  // The scope chip and the submit/clear button sit over the field; keep the typed text clear of them.
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-measure when the trailing content changes
  useLayoutEffect(() => {
    setTrailingWidth(trailingRef.current?.offsetWidth ?? 0);
  }, [canSubmit, scope, showing]);

  function submit() {
    if (!trimmed) {
      return;
    }
    setSubmitted(trimmed);
    onSubmit();
  }

  return (
    // biome-ignore lint/a11y/useSemanticElements: <search> is not yet supported by every target browser
    <form
      className="min-w-0 flex-1 basis-48 lg:max-w-xs"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
      role="search"
    >
      <Input
        hideLabel
        label={t(scope === "folder" ? "drive.toolbar.search.labelFolder" : "drive.toolbar.search.labelEverywhere")}
        leadingIcon={<Search />}
        onChange={(event) => onQueryChange(event.currentTarget.value)}
        onKeyDown={(event) => {
          if (event.key === "Escape" && (query || showing)) {
            event.preventDefault();
            event.stopPropagation();
            onClear();
          }
        }}
        placeholder={t("drive.toolbar.search.placeholder")}
        ref={inputRef}
        style={trailingWidth ? { paddingRight: trailingWidth + 12 } : undefined}
        trailing={
          <span className="flex items-center gap-0.5" ref={trailingRef}>
            {canSubmit ? (
              <IconButton
                icon={<CornerDownLeft />}
                label={t("drive.toolbar.search.submit")}
                onClick={submit}
                size="sm"
              />
            ) : showing ? (
              <IconButton icon={<X />} label={t("drive.toolbar.search.clear")} onClick={onClear} size="sm" />
            ) : null}
            <Menu
              items={(["folder", "everywhere"] as const).map((value) => ({
                icon: value === scope ? <Check /> : <span className="inline-block size-4 shrink-0" />,
                id: value,
                label: t(scopeLabels[value]),
                onSelect: () => onScopeChange(value),
              }))}
              label={formatMessage("drive.toolbar.search.scope.label", { scope: t(scopeLabels[scope]) })}
              trigger={
                <span className="inline-flex h-6 items-center gap-1 rounded-xs bg-accent-soft pr-1 pl-2 text-xs font-medium whitespace-nowrap text-accent-ink">
                  {t(scopeLabels[scope])}
                  <ChevronDown aria-hidden="true" />
                </span>
              }
              triggerClassName="h-7 min-w-0 rounded-xs"
              triggerVariant="ghost"
            />
          </span>
        }
        type="search"
        value={query}
      />
    </form>
  );
}
