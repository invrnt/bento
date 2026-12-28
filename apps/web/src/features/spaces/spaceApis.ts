import type { AlbumsApi } from "../../api/albums";
import { albumsApi, createAlbumsApi } from "../../api/albums";
import type { CleanupApi } from "../../api/cleanup";
import { cleanupApi, createCleanupApi } from "../../api/cleanup";
import { clientForSpace } from "../../api/client";
import type { DriveApi } from "../../api/drive";
import { createDriveApi, driveApi } from "../../api/drive";
import type { PhotosApi } from "../../api/photos";
import { createPhotosApi, photosApi } from "../../api/photos";
import type { SearchApi } from "../../api/search";
import { createSearchApi, searchApi } from "../../api/search";
import { personalSpaceId } from "../../api/spaces";
import type { TelegramImportRequest } from "../../api/telegram";
import { importFromTelegram } from "../../api/telegram";
import type { TrashApi } from "../trash/useTrash";
import { createTrashApi, defaultTrashApi } from "../trash/useTrash";

/**
 * The library's API clients bound to one space: every listing, search and count they ask for, and everything they
 * create or upload, is of that space. Whoever keeps one (an upload queue) stays in its space after a switch.
 */
export type SpaceApis = {
  albums: AlbumsApi;
  cleanup: CleanupApi;
  drive: DriveApi;
  importFromTelegram: (request: TelegramImportRequest) => ReturnType<typeof importFromTelegram>;
  photos: PhotosApi;
  search: SearchApi;
  trash: TrashApi;
};

/** With shared spaces off nothing names a space: the same requests as before they existed. */
const unscopedApis: SpaceApis = {
  albums: albumsApi,
  cleanup: cleanupApi,
  drive: driveApi,
  importFromTelegram: (request) => importFromTelegram(request),
  photos: photosApi,
  search: searchApi,
  trash: defaultTrashApi,
};

const bySpace = new Map<string, SpaceApis>();

/**
 * The same object for the same space, so hooks that depend on it do not load again. While shared spaces are `enabled`
 * Mi espacio is named too: a folder of another space opened under its address is refused, not shown as the person's own.
 */
export function spaceApis(spaceId: string, enabled = true): SpaceApis {
  if (!enabled && spaceId === personalSpaceId) return unscopedApis;
  const known = bySpace.get(spaceId);
  if (known) return known;
  const client = clientForSpace(spaceId);
  const apis: SpaceApis = {
    albums: createAlbumsApi(client.request, spaceId),
    cleanup: createCleanupApi(client.request, spaceId),
    drive: createDriveApi(spaceId),
    importFromTelegram: (request) => importFromTelegram({ ...request, space_id: spaceId }, client),
    photos: createPhotosApi(client.request, spaceId),
    search: createSearchApi({}, spaceId),
    trash: createTrashApi(spaceId),
  };
  bySpace.set(spaceId, apis);
  return apis;
}
