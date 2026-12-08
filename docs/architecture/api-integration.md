# API And Integration Architecture

## API Shape

All API routes live under `/api`. Request/response bodies use JSON except uploads/downloads/previews/thumbnails.

Use stable response envelopes for errors, not for successful resource responses unless a list needs pagination metadata.

## API Client

Frontend owns one typed API client in `apps/web/src/api`. Feature hooks use that client (there is no TanStack Query).

Do not duplicate endpoint URLs in feature components.

## External Integrations

- Telegram (MTProto, the user's own account through Telethon): accessed only by the `adapters/telegram_mtproto` adapters (session, account, chats, vault transport, `MtprotoRemotePartStore`), which `TelegramVaultBlobStore` and the sync engine use through ports. There is no Bot API and no webhook.
- ffmpeg: accessed only through media/thumbnail adapter code.
- RapidOCR: accessed only through `OCRProviderPort` adapter.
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

FastAPI-generated OpenAPI must stay available. Backend contributors must keep route summaries, response models, and error responses current enough for the frontend to rely on them.
