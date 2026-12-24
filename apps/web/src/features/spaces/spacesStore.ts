import { useSyncExternalStore } from "react";
import type { Space, SpaceJoin, SpacesApi } from "../../api/spaces";
import { spacesApi } from "../../api/spaces";
import type { ChangeStream } from "../../lib/changeStream";
import { changeStream } from "../../lib/changeStream";
import type { PollingStore } from "../../lib/pollingStore";
import { createPollingStore } from "../../lib/pollingStore";
import { errorCode } from "../onboarding/apiErrors";
import type { SpacesData } from "./spaceModel";
import { disabledSpaces, isDownloading } from "./spaceModel";

export type SpacesStore = PollingStore<SpacesData>;

/** The topic `spaces` announces every change but usage and download progress. */
export const spacesIdlePollMs = 60_000;
export const spacesBootstrapPollMs = 3_000;

/** An engine without the routes, or with the feature off, is the same for the app. */
function isUnavailable(error: unknown): boolean {
  const code = errorCode(error);
  return (
    code === "spaces_disabled" || (error as { status?: unknown } | null)?.status === 404 || error instanceof SyntaxError
  );
}

/** `probe` remembers that the joins said "off", so an engine without `enabled` is not asked for a 404 at every poll. */
export async function loadSpaces(
  api: Pick<SpacesApi, "list" | "listJoins">,
  probe: { off: boolean } = { off: false },
): Promise<SpacesData> {
  try {
    const list = await api.list();
    if (!hasItems(list) || list.enabled === false) return disabledSpaces;
    // An engine that does not send `enabled` yet says that they are off with the 404 of the joins.
    if (list.enabled === undefined && probe.off) return disabledSpaces;
    const joins = await api.listJoins().catch((error: unknown) => {
      probe.off = errorCode(error) === "spaces_disabled";
      throw error;
    });
    if (!hasItems(joins)) return disabledSpaces;
    return {
      canCreate: list.can_create === true,
      enabled: true,
      joins: joins.items as SpaceJoin[],
      limit: typeof list.limit === "number" ? list.limit : 0,
      spaces: list.items as Space[],
    };
  } catch (error) {
    if (isUnavailable(error)) return disabledSpaces;
    throw error;
  }
}

function hasItems(value: unknown): boolean {
  return typeof value === "object" && value !== null && Array.isArray((value as { items?: unknown }).items);
}

/** The person's spaces, shared by the switcher, the routes and every surface that names one. */
export function createSpacesStore(
  api: Pick<SpacesApi, "list" | "listJoins"> = spacesApi,
  stream: ChangeStream | null = changeStream,
): SpacesStore {
  const probe = { off: false };
  return createPollingStore(
    () => loadSpaces(api, probe),
    (data) =>
      data?.spaces.some((space) => space.kind === "shared" && isDownloading(space))
        ? spacesBootstrapPollMs
        : spacesIdlePollMs,
    { connect: stream ? (refetch) => stream.subscribe(["spaces"], refetch) : undefined },
  );
}

export const spacesStore = createSpacesStore();

export type SpacesState = {
  /** Null until the first answer; the last one stays through a failure. */
  data: SpacesData | null;
  failed: boolean;
  refresh: () => Promise<void>;
};

export function useSpaces(store: SpacesStore = spacesStore): SpacesState {
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot, store.getSnapshot);
  return { data: snapshot.data, failed: snapshot.error !== null, refresh: store.refresh };
}
