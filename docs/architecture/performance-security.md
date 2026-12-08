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

## Security

- Bind services to localhost by default in development.
- Never commit or log Telegram sessions, login tokens, API hash, raw chat IDs, or local secrets.
- Validate and normalize upload filenames; never trust client paths.
- Compute sha256 server-side for deduplication.
- Prevent path traversal in downloads, cache lookup, extraction, and JSONL export.
- Treat MIME sniffing as advisory; store declared and detected metadata.
- Untrusted media is decoded only by allowlisted Pillow formats (`adapters/media/image_formats.py`), including OCR input: RapidOCR and the `bento-ocr` helper receive the allowlist-decoded image (full resolution), never a path its own loader would open with every Pillow plugin. Thumbnail decoding and media tools are bounded; see [`thumbnails.md`](thumbnails.md) §1.
- Deleting moves items to the trash; remote blobs are removed only by trash purge (`/api/trash/purge`, or when the
  retention period ends) and storage reclaim.
- Vault blobs never reach Telegram in plaintext: the storage pipeline encrypts every blob through `BlobCipherPort` before upload.
- Desktop renderer has no Node.js access and communicates only through an allowlisted preload bridge.
- Desktop sidecars use loopback-only ephemeral ports, per-launch authentication, and strict origin validation.
  `DesktopSecurityMiddleware` applies the same origin and token checks to WebSocket handshakes (rejected with close
  code `1008` before accept, which the server answers as `403`), passes `lifespan`, and refuses any other ASGI scope.
- Every response carrying user file bytes (`/content`, `/motion`, `/download`, `/preview`, `/thumbnail`) sends
  `X-Content-Type-Options: nosniff` and the sandboxing `Content-Security-Policy` (`FILE_HARDENING_HEADERS` in
  `interfaces/http/routes_content.py`); each route keeps its own `Cache-Control` and `Content-Disposition`.
- Bento creates the data directory (plaintext catalog and blob cache) and its layout subdirectories owner-only
  (`0700`, `create_private_dir` in `infrastructure/db/migrate.py`). An existing directory keeps its mode; Windows
  ignores the mode.
- Settings marked secret must be redacted at schema, API, IPC, logging, diagnostics, crash-report, and export boundaries.
- Desktop secure storage uses Electron `safeStorage`; verify encryption availability and never fall back silently to plaintext when the OS key store is unavailable.

## Encryption Ports

Vault blobs are encrypted through `BlobCipherPort` (streaming AEAD, blob format v2, `adapters/security/stream_aead.py`)
with keys from `VaultCryptoPort`; see [`telegram-first.md`](telegram-first.md). The older `EncryptionPort`
(`NoOpEncryptionAdapter`, `LocalAesGcmEncryptionAdapter`) remains in `ports/security.py`; the legacy v1 AES-GCM
envelope is only read, to decrypt v1 blobs.

## Privacy

- No cloud AI services.
- OCR and embeddings run locally.
- The app must remain usable with OCR/embeddings disabled.
