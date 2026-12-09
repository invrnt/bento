# API And Integration Architecture

## API Shape

All API routes live under `/api`. Request/response bodies use JSON except uploads/downloads/previews/thumbnails.

Use stable response envelopes for errors, not for successful resource responses unless a list needs pagination metadata.

## API Client

Frontend owns one typed API client in `apps/web/src/api`. Feature hooks use that client (there is no TanStack Query).
Its request and response types come from the backend's OpenAPI schema ([Generated types](#generated-types)).

Do not duplicate endpoint URLs in feature components.

## External Integrations

- Telegram (MTProto, the user's own account through grammers): accessed only by the `bento_adapters::telegram_mtproto` adapters (session, account, chats, vault transport, `MtprotoRemotePartStore`), which `TelegramVaultBlobStore` and the sync engine use through ports. There is no Bot API and no webhook.
- ffmpeg: accessed only through media/thumbnail adapter code.
- OCR (the `bento-ocr` addon: ONNX Runtime with the PaddleOCR models RapidOCR used; ML Kit on Android): accessed only through `OCRProviderPort` adapters.
- llama.cpp server + managed GGUF model: accessed only through `EmbeddingProviderPort`/`EmbeddingRuntimePort` adapters; model files only through `ModelDownloaderPort`/`ModelStorePort`.
- sqlite-vec: accessed only through search/vector adapter.

## Configuration

Environment variables:

- `STORAGE_BACKEND=telegram|local|fake` (default `telegram`; `fake` is the development fake cloud)
- `BENTO_TELEGRAM_API_ID`, `BENTO_TELEGRAM_API_HASH` (Bento's own Telegram application, build configuration; see `docs/dev/telegram-credentials.md`)
- `HOST`, `API_PORT`, `WEB_PORT`; headless API protection: `BENTO_API_TOKEN`, `BENTO_ALLOWED_HOSTS` (see `docs/security/threat-model.md`, adversary 9)
- DB/cache/upload/model/journal/config paths.
- Worker concurrency and feature toggles for OCR/embeddings.

Missing Telegram config is not an error when `STORAGE_BACKEND=local`.

## OpenAPI

The engine serves OpenAPI at `/openapi.json`. It does not derive it from its axum handlers: the checked-in contract `apps/engine/contracts/openapi.json` is the source of truth the routes are written against, embedded and re-rendered deterministically by `bento_http::export_openapi`. A change to a route, response or error shape updates that contract in the same change, so the frontend can rely on it.

## Generated types

Both clients are generated from one checked-in snapshot, `apps/android/core/api/openapi.json`, a copy of the engine
contract `apps/engine/contracts/openapi.json` (refresh it with `./gradlew :core:api:updateOpenApiSnapshot`):

- Android: Kotlin DTOs and client functions at build time (`OpenApiKotlinGenerator`, drift check
  `:core:api:checkOpenApiDrift` fails when the snapshot differs from the engine contract).
- Web: `apps/web/src/api/generated/schema.ts`, one exported TypeScript type per component schema, written by the
  dependency-free `apps/web/scripts/generate-api-types.mjs`. Regenerate with `npm --prefix apps/web run generate:api`;
  the `Web` CI job runs `npm run check:api` and fails when the file is stale. The generated file is excluded from
  Biome and must not be edited by hand.

Mapping rules: `$ref` keeps the schema name, `anyOf` becomes a union, `enum` a literal union, `prefixItems` a tuple,
`additionalProperties` a `Record`. A schema reachable only from responses has every field required (the backend always
serializes every field); a schema reachable from a request body or parameter keeps the snapshot's `required` list.

The hand-written modules in `apps/web/src/api/*.ts` keep their exported names but derive each type from the generated
one with the helpers in `apps/web/src/api/derive.ts`:

- `Pick<Api.X, ...>` for the fields the client reads, so a renamed or removed backend field fails `tsc`.
- `Narrow<T, {...}>` for client-side literal unions where the backend serializes a `StrEnum` as `str`, and for fields
  the client treats as optional. It only accepts overrides assignable to the backend type.
- `Loose<T, keys>` for fields made optional (fixtures, older backends, error envelopes without `details`).
- `Override<T, {...}>` for unchecked differences; every use carries a comment saying why.

Endpoints without a `response_model` (`/activity`, `/trash*`, `/settings/schema`, `/settings/values`,
`/settings/validate`, `/settings/import/preview`, `/settings/export`) have no schema, so their response types stay
hand-written until the backend declares one. The Rust engine's `/work/summary`, `/work/pause|resume`,
`/admin/reindex/estimate` and the `repair_id`/`created` fields of `/admin/reindex` are not in the OpenAPI snapshot yet
(`api/work.ts`, `api/jobs.ts`).

### Known mismatches

Found while moving the web types onto the generated ones (December 2026). Each is kept with an explicit `Override` or
narrowed union and a comment, so the UI code compiles unchanged; fix them in the backend or the feature code:

- `Album.cover_asset`: the backend `AlbumResponse` has `cover_asset_id` and never embeds the asset, so album covers in
  the web UI are always empty.
- `SearchHit.processing_state`: typed as a search state (`indexing`, `pending`, `partial`, `disabled`), but the backend
  sends the asset's `ProcessingState` (`thumbnail_ready`, `ocr_pending`, …) or null; the results list falls back to
  the `partial` label for most real values.
- `SearchDeviceFacet.name`: nullable in the backend, typed `string` on the web.
- `JobType`: the backend enum also has `account_reload`, `inbox_import`, `remote_upload`, `backup_scan`,
  `backup_upload`, `trash_purge`, `cache_evict`, `sync_snapshot` and `pack_thumbnails`, which the jobs page has no
  label or icon for.
- `DevicePlatform`: the backend enum also has `android`.
- `BackupSuggestion.kind`: the backend enum also has `media_store` (Android buckets).
- `SmartSearchStatus.update`: client-only; the backend reports update progress only as `update_available.progress`.
- `ackSuggestions()` was typed `void`, but `POST /backup/suggestions/ack` returns `{ acknowledged: number }` (fixed).
