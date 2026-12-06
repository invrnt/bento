# Peer Device Indexing — Real-Model Verification Pass (2026-12-05)

Verification pass for Option 1 (`orchestration/execution/peer-indexing-contract.md`): desktop indexing of peer-device backups using `BlobKind.PREVIEW` only (0 original downloads), fail-closed `asset_sources` ToS enforcement, `asset_ocr_checks` + `sync_field_clocks` idempotency, and enriched photo metadata embeddings.

## Environment

| Item | Value |
|---|---|
| Host CPU / RAM | AMD Ryzen 7 5800H (16 logical CPUs), 15 GiB RAM |
| Model | `embeddinggemma-2-q8_0@6ea3e3a309d12a4779cfda98b8c19800d2d5da71/768` (309,855,456 B, SHA-256 verified) |
| Runtime | `dist/llama-server/linux-x64/llama-server` (`b12777`, Unix socket, 4 threads) |
| OCR | `RapidOCRAdapter` (bundled PP-OCRv6 ONNX models) |
| Vector index | `SQLiteVecSearchIndex` (`sqlite-vec` loaded) |
| Schema | Migrated cleanly `0001` → `0012_peer_indexing_ocr_checked` |

## Synthetic Phone Backup Corpus (Synced via `SQLiteSyncApplier.apply_batch`)

| Asset | `asset_sources` | Peer OCR state | Expected desktop work | Actual downloads |
|---|---|---|---|---|
| `a_bill` (Spanish electricity bill) | `phone_folder` (`Camera`) | None yet | Preview OCR + embedding | `PREVIEW` only |
| `a_recipe` (Spanish pasta recipe) | `phone_folder` (`Screenshots`) | None yet | Preview OCR + embedding | `PREVIEW` only |
| `a_dentist` (Spanish dental appointment) | `phone_folder` (`WhatsApp Images`) | None yet | Preview OCR + embedding | `PREVIEW` only |
| `a_beach_blank` (blank photo, album «Vacaciones en la playa») | `phone_folder` (`Camera`) | `asset_index.ocr_text=""` synced | Embedding only (skip OCR) | **0 bytes** |
| `a_mountain_blank` (blank photo, album «Senderismo montaña») | `phone_folder` (`Camera`) | None yet | Preview OCR (0 blocks → `asset_ocr_checks`) + embedding | `PREVIEW` only |
| `a_telegram_secret` (confidential bill) | `telegram` only | None | **Skipped (ToS fail-closed)** | **0 bytes** |
| `a_no_source` (peer photo without sources) | None | None | **Skipped (fail-closed)** | **0 bytes** |

## Measured Timings & Bandwidth

- **Model download & SHA-256 verify**: 309,855,456 B verified cleanly (re-verification 0.00 s).
- **`llama-server` ready**: **1.01 s** on Unix socket.
- **Downloads**: **0 `ORIGINAL` blobs** (0 B of 679,319 B originals); **73,894 B** total across the 4 `PREVIEW` blobs only.
- **Real RapidOCR (per 1200×800 preview)**:
  - `a_bill`: 0.991 s (4 blocks, cold)
  - `a_dentist`: 0.516 s (3 blocks)
  - `a_recipe`: 0.529 s (3 blocks)
  - `a_mountain_blank`: 0.395 s (0 blocks → recorded in `asset_ocr_checks`)
- **Real EmbeddingGemma 2 (768 dims, 4 threads)**:
  - `a_beach_blank`: 0.146 s
  - `a_bill`: 0.182 s
  - `a_dentist`: 0.168 s
  - `a_mountain_blank`: 0.115 s
  - `a_recipe`: 0.168 s
- **Idempotency**: Second `ReindexService.run(missing_only=True)` queued **0 jobs** (including for blank photo `a_mountain_blank` and already-OCRed `a_beach_blank`).

## Real Hybrid & Cross-Language Search Queries

| Query | Latency | #1 Result | Match reasons | Telegram/No-source leak |
|---|---|---|---|---|
| `recibo de luz` | 101.0 ms (cold) | `a_bill` | `ocr_text` (#1 block) + `semantic` (#2 photo) | None |
| `como cocinar espaguetis` | 36.8 ms | `a_recipe` | `ocr_text` (#1 block) + `semantic` (#2 photo) | None |
| `dentist appointment` (en → es) | 30.0 ms | `a_dentist` | `semantic` | None |
| `vacaciones en el mar` (0-text photo, 0 B downloaded) | 38.5 ms | `a_beach_blank` | `album`, `semantic` | None |

## Automated Suites Verified

- **Backend targeted + peer indexing tests**: 100/100 passed (`test_peer_indexing_domain.py`, `test_migration_0012.py`, `test_peer_ocr_and_embedding.py`, `test_peer_reindex_reembed.py`, `test_peer_indexing_e2e.py`, `test_chunk_embedding_service.py`).
- **Backend full pytest suite**: 0 failures across the entire suite after updating the deduplicated-filename expectation in `test_chunk_embedding_service.py`.
- **Web (`apps/web`)**: 52/52 test files, 400/400 tests passed, `tsc -b --noEmit` clean, `vite build` succeeded.
- **Site & docs links (`apps/site`)**: 97/97 tests passed (all relative doc links and es/en parity verified).
