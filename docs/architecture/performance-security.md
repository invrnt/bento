# Performance And Security

## Performance

- Use micro-thumbnails (256 px WebP Q=65, bundled in encrypted `.tpack` packs) in grids and search results, and previews (1600 px / 1024 px WebP) in viewers; never load originals for listing. See [`thumbnails.md`](thumbnails.md).
- API upload path must respond after blob storage, asset creation, and job enqueue; OCR/embedding work remains background.
- Worker default concurrency is `1`.
- Batch OCR and embeddings conservatively.
- Thumbnails run before OCR and embeddings.
- Videos receive one thumbnail at second `min(1, 10%)`; there is no deep video indexing.
- Long videos are not processed deeply by default.
- Virtualize photo grids, timelines, and long Drive lists.
- Use cursor/limit pagination for lists and search.
- Remote originals above 32 MiB stream by range through the stream chunk cache (`AssetContentService` with
  `StreamChunkCachePort`, adapter `bento_adapters::storage::stream_chunks::FsStreamChunkCache`): remote reads are
  whole 1 MiB-aligned plaintext chunks stored under `data/cache/stream/<blob_id>/<index>.chunk`, bounded to 512 MiB
  with least-recently-used eviction (reads bump the file time, so the order survives restarts), single-flighted per
  chunk, and written atomically. The chunks are plaintext on local disk, like the blob cache; a blob's chunks are
  dropped once the whole blob is in the blob cache and when it is purged from the trash, and "Liberar espacio" reclaims
  them. Cache failures only cost a remote read. `GET /assets/{id}/content` reads ahead up to 4 chunks concurrently for
  remote originals (the MTProto download semaphore still bounds real Telegram concurrency).

## Security

- Bind services to localhost by default in development.
- Never commit or log Telegram sessions, login tokens, API hash, raw chat IDs, or local secrets.
- Validate and normalize upload filenames; never trust client paths.
- Compute sha256 server-side for deduplication.
- Prevent path traversal in downloads, cache lookup, extraction, and JSONL export. Stream chunk cache paths accept only
  blob ids made of ASCII letters, digits, `-`, `_` and `.` (not leading `.`).
- Treat MIME sniffing as advisory; store declared and detected metadata.
- Untrusted media is decoded only in allowlisted, content-sniffed formats (`bento_adapters::media::image_formats`), including OCR input: the `bento-ocr` helper decodes its input through the same allowlist (`bento_adapters::ocr::image_input`, full resolution) before the models see it, and the engine checks the format before spawning it. Thumbnail decoding and media tools are bounded; see [`thumbnails.md`](thumbnails.md) §1.
- Deleting moves items to the trash; remote blobs are removed only by trash purge (`/api/trash/purge`, or when the
  retention period ends) and storage reclaim.
- Vault blobs never reach Telegram in plaintext: the storage pipeline encrypts every blob through `BlobCipherPort` before upload.
- Desktop renderer has no Node.js access and communicates only through an allowlisted preload bridge.
- The desktop sidecar uses a loopback-only ephemeral port, per-launch authentication, and strict origin validation.
  `DesktopSecurityMiddleware` (`bento-cli/src/desktop/security.rs`, a `RequestGate` of `bento-http`) applies the same
  origin and token checks to WebSocket handshakes, which are refused with `403` before the upgrade.
- Every response carrying user file bytes (`/content`, `/motion`, `/download`, `/preview`, `/thumbnail`) sends
  `X-Content-Type-Options: nosniff` and the sandboxing `Content-Security-Policy` (`FILE_HARDENING_HEADERS` in
  `bento-http/src/routes_content.rs`); each route keeps its own `Cache-Control` and `Content-Disposition`.
- Bento creates the data directory (plaintext catalog and blob cache) and its layout subdirectories owner-only
  (`0700`, `create_private_dir` in `bento-infrastructure/src/db/migrate.rs`). An existing directory keeps its mode; Windows
  ignores the mode.
- Settings marked secret must be redacted at schema, API, IPC, logging, diagnostics, crash-report, and export boundaries.
- Desktop secure storage uses Electron `safeStorage`; verify encryption availability and never fall back silently to plaintext when the OS key store is unavailable.

## Encryption Ports

Vault blobs are encrypted through `BlobCipherPort` (streaming AEAD, blob format v2, `bento_adapters::security::stream_aead`)
with keys from `VaultCryptoPort`; see [`telegram-first.md`](telegram-first.md). The older `EncryptionPort`
(`NoOpEncryptionAdapter`, `LocalAesGcmEncryptionAdapter`) remains in `bento_ports::security`; the legacy v1 AES-GCM
envelope is only read, to decrypt v1 blobs.

## Privacy

- No cloud AI services.
- OCR and embeddings run locally.
- The app must remain usable with OCR/embeddings disabled.
