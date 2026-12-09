# Routing And Entrypoints

## Backend Entrypoints

- Engine (API + worker in one process): `bento-sidecar api [--migrate]` (`bento-cli` crate, `src/desktop/launcher.rs`);
  `bento-sidecar worker` runs the worker alone and `bento-sidecar migrate` only upgrades the catalog. The headless
  `bento daemon run` hosts the same API and worker tasks; Android starts them through `bento-ffi`.
- Telegram has no inbound HTTP entrypoint: the engine reaches the user's account through an in-process MTProto client
  (grammers). The Bot API webhook was removed.
- Desktop main: Electron entry under `apps/desktop/src/main`; it supervises the packaged `bento-sidecar` and loads the compiled web renderer.

## HTTP Route Groups

- Health/settings: `/api/health`, `/api/version`, `/api/settings`
- Editable settings: `/api/settings/schema`, `/api/settings/values`, `/api/settings/validate`, `/api/settings/import/preview`, `/api/settings/export`
- Assets/upload: `/api/assets/*`
- Drive: `/api/drive/*`
- Photos: `/api/photos/*`
- Search: `/api/search`
- Jobs/admin: `/api/jobs`, `/api/work/*`, `/api/admin/reindex`, `/api/admin/storage/reclaim`
- Activity, trash and live updates: `/api/activity`, `/api/trash/*`, `/api/events` (Server-Sent Events)
- Account and vault: `/api/account/*`, `/api/vault/*`
- Telegram import and sharing: `/api/telegram/*`, `/api/assets/{asset_id}/share/telegram`
- Devices, pairing and sync: `/api/devices/*`, `/api/pairing/*`, `/api/sync/*`
- Backup and storage: `/api/backup/*`, `/api/storage/local`
- Smart search and addons: `/api/smart-search/*`, `/api/addons/*`
- Android imports: `/api/android/*`
- Desktop readiness (not in the OpenAPI schema): `/api/desktop/readiness`
- Fake cloud, development only (`STORAGE_BACKEND=fake`, not production): `/api/dev/fake-telegram/*`

The full list is `docs/api/endpoint-map.md`.

Keep routers thin: parse requests, call use cases, map errors.

## Frontend Routes

Vite SPA with client-side routing (`apps/web/src/routes/routeConfig.ts`).

- `/`: redirect to `/photos`.
- `/search`: global search results.
- `/photos`: timeline.
- `/photos/:assetId`: lightbox/deep link.
- `/albums`: album list.
- `/albums/:albumId`: album detail.
- `/favorites`: favorite photos/assets.
- `/drive`: root folder.
- `/drive/folders/:folderId`: folder browser.
- `/documents`: document filtered search/list.
- `/activity`: background work grouped by purpose, failures and notices (`design/activity.md`).
- `/jobs`: retired; replaced with `/activity` in history.
- `/trash`: trash.
- `/settings`, `/settings/:section`: settings and storage status.
- `/join`: pairing link landing (`/join#...`).

The sidebar and top global search bar remain visible on all main routes.

In desktop mode, `/settings` may call the narrow preload bridge for secret mutations, native path selection, apply/restart progress, and platform metadata. Browser mode must feature-detect this bridge and remain functional for status and non-secret configuration.

## UI Command Entrypoints

- `Cmd/Ctrl+K`: focus global search.
- Drag-and-drop upload in Drive and Photos.
- Context menu for Drive file/folder actions.
- Lightbox actions for photo/video favorite and album assignment.
