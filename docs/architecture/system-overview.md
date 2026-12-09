# System Overview

Bento is a local-first private cloud that uses the user's own Telegram account (MTProto) as end-to-end encrypted storage and as the replication log between devices. Each device keeps product state, metadata, indexes, jobs, previews, thumbnails, folders, and albums in its local SQLite replica. See `architecture/telegram-first.md`.

## Runtime Processes

- `desktop`: Electron main/preload process; owns the native window, lifecycle, secure desktop secrets, file pickers, updates, and supervision of the local engine sidecar.
- `web`: React + Vite UI served locally.
- `engine`: the Rust engine (`apps/engine`), one process with two roles:
  - `api`: axum HTTP interface (`bento-http`), local settings, upload orchestration, use-case boundary.
  - `worker`: background job loops (`bento-worker`) running as tokio tasks in the same process.
- `relay` (hosted, optional): stateless Cloudflare Worker that relays encrypted pairing frames for a few minutes (`apps/relay`).

In packaged desktop builds, Electron loads the compiled React renderer and supervises the packaged `bento-sidecar` (API and worker in one process) on a loopback-only ephemeral port. Docker Compose remains a supported development and headless deployment path; it is not a runtime dependency for desktop users. Telegram access is an in-process MTProto client (grammers) in the engine; no extra local server is needed.

See `architecture/desktop-runtime-settings.md` for lifecycle, configuration precedence, IPC, secrets, and packaging rules.

## Storage Model

- SQLite is the source of truth.
- Local filesystem volumes store DB, cache, uploads, models, journals, and config.
- `LocalBlobStoreAdapter` must be fully functional without Telegram.
- `TelegramVaultBlobStore` (`bento_adapters::storage::telegram_vault_blob_store`) encrypts each blob on the device and uploads it as `.bpart` documents to the vault Files channel through `MtprotoRemotePartStore` (MTProto, the user's own account); part message identifiers are stored in SQLite. There is no Bot API server.

## Core Flow

1. UI, CLI, Android share/backup, or a Telegram import (`POST /api/telegram/import`, MTProto) provides a file.
2. API stores temp file, computes sha256, detects duplicates, extracts basic metadata.
3. API stores blob through `BlobStorePort`, creates asset, writes manifest events, enqueues jobs.
4. API responds quickly with asset state.
5. Worker creates thumbnails/previews first, then metadata enrichment, OCR, embeddings, and indexes.
6. UI polls/subscribes through API and displays indexing states without blocking.

## Configuration Flow

1. A central typed settings registry defines keys, types, defaults, constraints, sensitivity, source, and restart scope.
2. Non-secret user choices persist in SQLite; secrets are referenced by opaque IDs and stored by the Electron main process with the operating-system-backed secure store.
3. Desktop main launches sidecars from one effective settings snapshot and never writes a plaintext `.env` file.
4. Applying changes validates the full candidate configuration, persists it atomically, and restarts only the affected process group.
5. Headless/Docker mode continues to accept environment variables and clearly reports UI-locked overrides.

## Replaceable Adapters

- Blob storage: local, Telegram (vault), development fake cloud.
- OCR: the `bento-ocr` addon (ONNX Runtime, PaddleOCR models), ML Kit on Android, mock, disabled.
- Embeddings: managed GGUF model (EmbeddingGemma 2, pinned and SHA-256 verified) on a worker-supervised local llama.cpp server bound to a Unix socket or loopback with a per-launch key, custom GGUF (advanced), mock, disabled. Vectors are tagged by embedding space (`api/smart-search-contract.md`, `design/smart-search.md`).
- Vector DB: sqlite-vec.
- Jobs: SQLite queue.
- UI surfaces: Drive and Photos replaceable without changing domain.

## Mandatory Failure Behavior

- App starts and works in local storage mode with no Telegram config.
- App starts and searches by name/metadata/FTS if embeddings are disabled.
- OCR and embedding failures move assets to partial failure states, not full UI failure.
- Worker crashes must leave jobs retryable or failed with visible errors.
