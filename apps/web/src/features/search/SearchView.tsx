import { SearchX } from "lucide-react";
import type { ReactNode } from "react";
import { useEffect, useMemo, useState } from "react";
import type { SearchApi, SearchDeviceFacet, SearchHit } from "../../api/search";
import { PageHeader } from "../../components/PageHeader";
import { EmptyState, ErrorState, LoadingState } from "../../components/States";
import { t } from "../../i18n/dictionary";
import { cx } from "../../lib/cx";
import { SearchFiltersBar } from "./SearchFiltersBar";
import { SearchResultsList } from "./SearchResultsList";
import type { SearchFilters, SearchScope } from "./searchFilters";
import { parseSearchFilters, toUrlSearch } from "./searchFilters";
import { useSearchResults } from "./useSearchResults";

export type SearchViewProps = {
  client?: SearchApi;
  /** Replaces the default results list (Documents adds Quick Look and sharing). */
  renderResults?: (items: SearchHit[]) => ReactNode;
  scope?: SearchScope;
};

export function SearchView({ client, renderResults, scope = "global" }: SearchViewProps) {
  const initialFilters = useMemo(() => parseSearchFilters(window.location.search, scope), [scope]);
  const [filters, setFilters] = useState<SearchFilters>(initialFilters);
  const results = useSearchResults(filters, client);
  const title = scope === "documents" ? t("documents.title") : t("search.title");
  const body = scope === "documents" ? t("documents.subtitle") : t("search.subtitle");
  const items = results.data?.items ?? [];
  const refreshing = results.isLoading && results.data !== null;
  const devices = useKnownDevices(results.data?.devices);

  function updateFilters(nextFilters: SearchFilters): void {
    setFilters(nextFilters);
    const nextSearch = toUrlSearch(nextFilters);
    const nextUrl = `${window.location.pathname}${nextSearch ? `?${nextSearch}` : ""}`;
    window.history.pushState({}, "", nextUrl);
  }

  return (
    <div className="grid w-full gap-8">
      <PageHeader description={body} title={title}>
        <SearchFiltersBar devices={devices} filters={filters} onChange={updateFilters} scope={scope} />
      </PageHeader>

      {results.isLoading && results.data === null ? <LoadingState label={t("search.loading")} /> : null}
      {results.error ? <ErrorState body={t("search.error")} onRetry={results.refetch} /> : null}
      {!results.isLoading && !results.error && results.data && items.length === 0 ? (
        <EmptyState body={t("search.empty.body")} icon={<SearchX />} title={t("search.empty.title")} />
      ) : null}
      {!results.error && items.length > 0 ? (
        <div
          aria-busy={refreshing || undefined}
          className={cx("transition-opacity duration-150", refreshing && "opacity-60")}
        >
          {renderResults ? renderResults(items) : <SearchResultsList items={items} />}
        </div>
      ) : null}
    </div>
  );
}

/** Devices seen in any response so far: narrowing to one device must not hide the others from the filter. */
function useKnownDevices(latest: SearchDeviceFacet[] | undefined): SearchDeviceFacet[] {
  const [known, setKnown] = useState<SearchDeviceFacet[]>([]);
  useEffect(() => {
    if (!latest || latest.length === 0) return;
    setKnown((current) => {
      const byId = new Map(current.map((device) => [device.id, device]));
      let changed = false;
      for (const device of latest) {
        const previous = byId.get(device.id);
        if (!previous || previous.name !== device.name) {
          byId.set(device.id, device);
          changed = true;
        }
      }
      return changed ? [...byId.values()].sort((left, right) => left.name.localeCompare(right.name)) : current;
    });
  }, [latest]);
  return known;
}
