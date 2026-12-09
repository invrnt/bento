# Product: Storage And Telegram

## Scope

Storage abstracts blob persistence behind `BlobStorePort`. The binding contract for Telegram storage and sync is
[`architecture/telegram-first.md`](../architecture/telegram-first.md).

## Backends (`STORAGE_BACKEND`)

- `local`: `LocalBlobStoreAdapter` keeps originals in local volumes; works with no Telegram account.
- `telegram`: the user's own Telegram account over MTProto (grammers, in the engine). Bento creates a vault of private channels and
  uploads end-to-end encrypted blobs as documents, split into parts (`telegram_part_size_mb`). Ingestion is
  local-first: the blob is stored locally, then a `remote_upload` job uploads it and the local file becomes an LRU
  cache entry (`cache_max_gb`). Blobs are downloaded on demand, with Range reads for streaming.
- `fake`: the fake Telegram cloud for tests and demos; rejected in production.

## Rules

- SQLite holds Telegram identifiers (channel id, message id per part) and business state; Telegram history is never
  business state, except the encrypted sync batches defined by the architecture contract.
- Telegram only ever receives ciphertext; the adapter never assumes plaintext.
- Bento's own `api_id`/`api_hash` ship as build configuration ([`dev/telegram-credentials.md`](../dev/telegram-credentials.md));
  users never enter them.
