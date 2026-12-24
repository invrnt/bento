import type { ApiClientOptions } from "./client";
import { apiClient, clientForSpace, createApiClient } from "./client";
import type { Narrow, Override } from "./derive";
import type * as Api from "./generated/schema";

export type SearchResultType = Api.SearchResultType;

/**
 * The states the results list labels. MISMATCH: the backend sends the asset's `ProcessingState` (`thumbnail_ready`,
 * `ocr_pending`, …) or null, never `indexing`/`pending`/`partial`/`disabled`; the list falls back to `partial` for
 * them.
 */
export type SearchProcessingState = "indexed" | "indexing" | "pending" | "partial" | "disabled" | "failed";

/** `SearchItemResponse` fields the search views read; `score`, `subtitle` and `thumbnail_url` optional for fixtures. */
export type SearchHit = Override<
  Pick<
    Api.SearchItemResponse,
    "asset_id" | "id" | "processing_state" | "reason" | "score" | "subtitle" | "thumbnail_url" | "title" | "type"
  >,
  {
    asset_id?: string | null;
    /** The folder holding the result (null is Root); optional for fixtures. */
    folder_id?: string | null;
    folder_name?: string | null;
    /** Why it matched, as codes (`ocr_text`, `filename`, `semantic`, …); optional for fixtures. */
    match_reasons?: string[];
    // MISMATCH: the backend sends the asset's `ProcessingState` or null; see `SearchProcessingState`.
    processing_state: SearchProcessingState;
    score?: number | null;
    /** The space it is in; told apart when the search was in all of them. */
    space_id?: string;
    subtitle?: string | null;
    thumbnail_url?: string | null;
    type: SearchResultType;
  }
>;

export type SearchFacet = Narrow<Api.SearchFacetResponse, { type: SearchResultType }>;

/** MISMATCH, kept so the filters bar compiles: the backend's `name` is nullable (a device without a known name). */
export type SearchDeviceFacet = Override<Api.SearchDeviceFacetResponse, { name: string }>;

export type SearchResponse = Override<
  Api.SearchResponse,
  {
    /** Devices assets were added from (filter with `SearchRequest.deviceId`), when the backend reports them. */
    devices?: SearchDeviceFacet[];
    facets: SearchFacet[];
    items: SearchHit[];
  }
>;

export type SearchRequest = {
  cursor?: string;
  dateFrom?: string;
  dateTo?: string;
  /** Only assets added from this device (`asset_sources`). */
  deviceId?: string;
  folderId?: string;
  limit?: number;
  q?: string;
  /** A space id, or `all`; the personal space when missing. */
  space?: string;
  type?: SearchResultType;
};

export type SearchApi = {
  search: (request: SearchRequest) => Promise<SearchResponse>;
};

/** `spaceId`: the space searched when a request names none. */
export function createSearchApi(options: ApiClientOptions = {}, spaceId?: string): SearchApi {
  const base = options.baseUrl || options.fetcher ? createApiClient(options) : apiClient;
  const client = spaceId ? clientForSpace(spaceId, base) : base;

  return {
    search(request) {
      return client.request<SearchResponse>(`/search${toQueryString({ space: spaceId, ...request })}`);
    },
  };
}

export const searchApi = createSearchApi();

function toQueryString(request: SearchRequest): string {
  const params = new URLSearchParams();

  appendIfPresent(params, "q", request.q);
  appendIfPresent(params, "type", request.type);
  appendIfPresent(params, "folder_id", request.folderId);
  appendIfPresent(params, "date_from", request.dateFrom);
  appendIfPresent(params, "date_to", request.dateTo);
  appendIfPresent(params, "device_id", request.deviceId);
  appendIfPresent(params, "space", request.space);
  appendIfPresent(params, "cursor", request.cursor);

  if (request.limit !== undefined) {
    params.set("limit", String(request.limit));
  }

  const query = params.toString();

  return query ? `?${query}` : "";
}

function appendIfPresent(params: URLSearchParams, key: string, value: string | undefined): void {
  const normalized = value?.trim();

  if (normalized) {
    params.set(key, normalized);
  }
}
