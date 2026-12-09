# Boundaries And Layers

## Dependency Rule

The engine (`apps/engine`) is a Cargo workspace with one crate per layer:

```txt
bento-http, bento-worker, bento-cli, bento-ffi   (interfaces)
        -> bento-infrastructure                  (composition root: services.rs, settings, runtime)
        -> bento-application, bento-adapters
bento-application -> bento-ports -> bento-domain
bento-adapters    -> bento-ports -> bento-domain
bento-domain      -> no other Bento crate, no IO
```

Allowed dependencies (each crate's `[dependencies]` in its `Cargo.toml`):

- `bento-domain`: no Bento crate; only pure libraries (serde, chrono, uuid, regex, hashing). No IO, no async.
- `bento-ports`: `bento-domain`; port traits (`#[async_trait] pub trait FooPort: Send + Sync`) and the records they
  exchange.
- `bento-application`: `bento-domain` and `bento-ports`; use cases receive ports as `Arc<dyn FooPort>`.
- `bento-adapters`: `bento-domain` and `bento-ports` (never `bento-application` or `bento-infrastructure`); SQLite,
  Telegram, media, OCR, embeddings, filesystem.
- `bento-infrastructure`: adapters, application, settings, the SQLite database setup and the runtime wiring.
- Interfaces (`bento-http` axum routes, `bento-worker` job loops, `bento-cli` `bento`/`bento-sidecar` binaries,
  `bento-ffi` uniffi surface for Android): `bento-infrastructure` for wiring, application services, DTO mappers.
- `bento-ocr` (desktop OCR addon binary) uses only `bento-adapters`.

Enforced by the crate graph: a crate can only `use` the crates its `Cargo.toml` depends on, so `cargo build` fails on
a layer violation. Adding a dependency edge between Bento crates is an architecture change and needs this document
updated first. Contracts shared by a use case and an adapter (records, enums, sync state keys, pure helpers) live in
`bento-ports` or `bento-domain`; wiring that builds use cases from settings and adapters lives in
`bento-infrastructure`.

Forbidden:

- `bento-domain` using axum, rusqlite, Telegram, OCR, embeddings, ffmpeg, filesystem adapters, or React concepts.
- React components importing backend internals or duplicating backend business rules.
- HTTP handlers running SQL or calling repositories directly when an application use case exists.

## Ports

Required ports:

- `BlobStorePort`
- `AssetRepositoryPort`
- `FolderRepositoryPort`
- `SearchIndexPort`
- `EmbeddingProviderPort`
- `OCRProviderPort`
- `ThumbnailPort`
- `JobQueuePort`
- `EncryptionPort`
- `ManifestJournalPort`
- `SettingsRepositoryPort`

## Use Case Pattern

- Use cases accept validated command/query DTOs.
- Use cases return domain/application result DTOs.
- Use cases depend on ports, not adapters.
- HTTP request/response types (serde) map to/from use case DTOs at the interface boundary.

## Domain Modules

- `assets`: assets, variants, metadata, processing state.
- `drive`: folders, drive items, move/rename operations.
- `photos`: timeline, albums, favorites.
- `search`: query intent, hits, facets, explanations.
- `indexing`: indexable units, OCR blocks, embedding records, PDF pages, video segments.
- `jobs`: job entity, status, type, attempts.
- `storage`: blob refs and object kinds.
- `security`: encryption metadata and policy.
- `settings`: runtime configuration exposed to UI.
