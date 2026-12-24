import type { AlbumsApi } from "../../api/albums";
import { albumsApi, createAlbumsApi } from "../../api/albums";
import type { RequestOptions } from "../../api/client";
import { apiClient } from "../../api/client";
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
  drive: DriveApi;
  importFromTelegram: (request: TelegramImportRequest) => ReturnType<typeof importFromTelegram>;
  photos: PhotosApi;
  search: SearchApi;
  trash: TrashApi;
};

/** The personal space sends no space at all: the same requests as before spaces existed. */
const personalApis: SpaceApis = {
  albums: albumsApi,
  drive: driveApi,
  importFromTelegram: (request) => importFromTelegram(request),
  photos: photosApi,
  search: searchApi,
  trash: defaultTrashApi,
};

const request = <TResponse>(path: string, options?: RequestOptions) => apiClient.request<TResponse>(path, options);

const bySpace = new Map<string, SpaceApis>();

/** The same object for the same space, so hooks that depend on it do not load again. */
export function spaceApis(spaceId: string): SpaceApis {
  if (spaceId === personalSpaceId) return personalApis;
  const known = bySpace.get(spaceId);
  if (known) return known;
  const apis: SpaceApis = {
    albums: createAlbumsApi(request, spaceId),
    drive: createDriveApi(spaceId),
    importFromTelegram: (request) => importFromTelegram({ ...request, space_id: spaceId }),
    photos: createPhotosApi(request, spaceId),
    search: createSearchApi({}, spaceId),
    trash: createTrashApi(spaceId),
  };
  bySpace.set(spaceId, apis);
  return apis;
}
