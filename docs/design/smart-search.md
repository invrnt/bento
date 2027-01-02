# Smart Search

Design document for on-device smart search. API contract: [`api/smart-search-contract.md`](../api/smart-search-contract.md);
pinning and bump procedure: [`dev/smart-search.md`](../dev/smart-search.md). Decision D2 (Gemma use-policy review) is open.

Goal: one-click, fully on-device smart search (búsqueda por significado). The person turns on one switch in Ajustes › Búsqueda inteligente; Bento shows the size and license, downloads a pinned model in the background with progress, pause/resume and resume after a dropped connection, verifies a pinned SHA-256, starts a local llama.cpp embedding server, indexes the library with the CPU-safe defaults and reports clear states. Nothing about the person's files leaves the device and there is no telemetry.

Binding research: `research/embedding-models-2026.md` (model choice, licenses, file pins, llama.cpp distribution). It replaces the earlier `jina-embeddings-v5-omni-nano` target: that model is CC BY-NC 4.0 and has no official GGUF. The measurement spike notes and raw results are in `scripts/spikes/smart-search/` (its scripts are in git history), with results in that doc §Measured.

## Model pins (from the research, 2026-11-26)

| Role                    | Repo @ commit                                                                                                               | File                                | Bytes       | SHA-256                                                            | License    | Dims                  | Prefixes                                                                                               |
| ----------------------- | --------------------------------------------------------------------------------------------------------------------------- | ----------------------------------- | ----------- | ------------------------------------------------------------------ | ---------- | --------------------- | ------------------------------------------------------------------------------------------------------ |
| **Default text**        | `ggml-org/embeddinggemma-2-GGUF` @`6ea3e3a309d12a4779cfda98b8c19800d2d5da71` (source `google/embeddinggemma-2` @`f9972ac2`) | `embeddinggemma-2-Q8_0.gguf`        | 309,855,456 | `2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135` | Apache-2.0 | 768 (MRL 512/256/128) | query `task: search result \| query: {q}` · doc `title: {title\|none} \| text: {chunk}` · mean pooling |
| Image add-on (deferred) | same repo/commit                                                                                                            | `mmproj-embeddinggemma-2-Q8_0.gguf` | 554,821,056 | `0531309472a6bc6f4b146c3736eee7795ec9db1903c25490d3c937490cef6dd8` | Apache-2.0 | same space            | images: no prefix                                                                                      |
| Fallback text           | `Qwen/Qwen3-Embedding-0.6B-GGUF` @`370f27d7550e0def9b39c1f16d3fbaa13aa67728`                                                | `Qwen3-Embedding-0.6B-Q8_0.gguf`    | 639,150,592 | `06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439` | Apache-2.0 | 1024 (MRL 32-1024)    | query `Instruct: Given a search query, retrieve relevant files\nQuery:{q}` · doc none · last pooling   |
| Runtime                 | `ggml-org/llama.cpp` tag `b12777` (minimum `b11454`, which adds the `gemma-embedding2` architecture)                        | `llama-server` built by Bento       | —           | per-build, in `SHA256SUMS`                                         | MIT        | —                     | —                                                                                                      |

`-c 2048 -ub 2048 -b 2048 -np 1 --pooling mean` for the default (measured working at b12777, see the research doc §Measured). `-c` must be set explicitly because the GGUF advertises 262,144 tokens. Never use F16 weights for EmbeddingGemma 2: its card warns that F16 produces NaN. The SHA-256 values are the HF LFS object ids; the manifest (`bento-infrastructure/src/models/manifest.json`) is the source of truth.

Scope: web UI + desktop (Electron) + headless/CLI daemon + Docker. Android: query-only search by meaning (D6, §Android); full on-phone indexing is out of scope.

## Product contract (binding for the UI)

Settings › Smart search › "Search by meaning" is a managed capability. Turning on the switch (`SmartSearchSection.tsx`) opens a confirmation sheet (`ActivationSheet.tsx`) instead of saving `embeddings_provider` right away.

Spanish copy (source of truth; English is translated by dictionary):

| Key | es |
|---|---|
| `smartSearch.semantic.label` | Buscar por significado |
| `smartSearch.semantic.body` | Encuentra cosas aunque no recuerdes las palabras exactas, como «cumpleaños en la playa». Funciona en este equipo, sin internet. |
| `smartSearch.activate.title` | Activar la búsqueda por significado |
| `smartSearch.activate.body` | Bento descargará un modelo de {size} desde {host} y lo guardará en este equipo. Después revisará tus archivos poco a poco, sin frenar el equipo. Tus archivos no salen de este equipo. |
| `smartSearch.activate.license` | Modelo: {modelName} · Licencia {license} |
| `smartSearch.activate.confirm` | Descargar y activar |
| `smartSearch.activate.space` | Necesitas {size} libres. Ahora tienes {free}. |
| `smartSearch.state.downloading` | Descargando… {done} de {total} |
| `smartSearch.state.paused` | En pausa · {done} de {total} |
| `smartSearch.state.waitingNetwork` | Esperando conexión · se reanudará sola |
| `smartSearch.state.verifying` | Comprobando el archivo… |
| `smartSearch.state.starting` | Preparando… |
| `smartSearch.state.indexing` | Revisando tus archivos · {done} de {total} |
| `smartSearch.state.ready` | Lista |
| `smartSearch.state.error.download` | No se pudo descargar el modelo. |
| `smartSearch.state.error.checksum` | El archivo descargado no es correcto y se borró. |
| `smartSearch.state.error.space` | No hay espacio suficiente en este equipo. |
| `smartSearch.state.error.runtime` | El motor de búsqueda no pudo iniciar en este equipo. |
| `smartSearch.action.pause` / `resume` / `retry` / `cancel` | Pausar / Reanudar / Reintentar / Cancelar |
| `smartSearch.action.remove` | Quitar el modelo y liberar {size} |
| `smartSearch.remove.confirm` | La búsqueda por nombre, fecha y texto seguirá funcionando. Puedes volver a activarla cuando quieras. |

States (one domain enum, `SmartSearchState`): `off → downloading ⇄ paused → verifying → starting → indexing → ready`; any of `downloading/verifying/starting/indexing` → `error(code)` → `retry` returns to the step that failed (download resumes from the partial file; a checksum error restarts from zero). `waiting_network` is a sub-state of `downloading`. `ready` with new files shows `indexing` again only when the backlog is over 50 items (no flicker for one upload).

Accessibility: the switch, sheet and progress are keyboard reachable in order; progress is a `role="progressbar"` with `aria-valuenow/max` and a text equivalent; state changes are announced through the existing polite live region, at most every 10 % or on state change; the remove action is a destructive confirm dialog with focus returned to the trigger; visible focus everywhere.

Privacy: the download is the only network call. It sends no identifiers beyond what HTTPS needs (no cookies, no `Authorization`, a generic `User-Agent: Bento/<version>`). Everything else stays local. The privacy page names the download host (see §Legal).

## Distribution decisions (confirmed by the maintainer 2026-11-26, §Decisions D3/D4)

- **Model file**: download from the publisher's Hugging Face repo, **pinned to a commit**: `https://huggingface.co/<repo>/resolve/<commit-sha>/<file>`, and verify against the SHA-256 that Hugging Face publishes for that LFS object (recorded in the manifest at pin time). Mirroring the file as a Bento GitHub release asset is allowed by Apache-2.0 if the LICENSE text goes along. The source repos ship no LICENSE file, so Bento ships the Apache-2.0 text from `bento-infrastructure/src/models/licenses/`. A mirror could serve as a **fallback URL** in the manifest; none is published (D3). Reasons for HF first: no 300 MB+ per-release upload, no bandwidth bill, and the pin plus hash gives the same integrity. Reasons to add the mirror: HF outages, rate limits, or the publisher deleting the repo. The downloader tries the URLs in order; all must yield the same hash.
- **llama.cpp server**: Bento builds `llama-server` itself from tag `b12777` (`scripts/build-llama-server.{sh,ps1}`, run by `bento-release` on each platform) for linux-x64, linux-arm64, win32-x64, win32-arm64, darwin-arm64 and darwin-x64.
  - Build flags: `-DGGML_NATIVE=OFF -DGGML_BACKEND_DL=ON -DGGML_CPU_ALL_VARIANTS=ON` on x64 and arm64 Linux/Windows, plus `-DLLAMA_CURL=OFF` and no examples or tests. macOS arm64 uses Metal/Accelerate. macOS x64 uses `GGML_NATIVE=OFF`: the official macOS x64 release sets neither flag and may need the CI runner's CPU features.
  - Why not repackage the official archives: they are not codesigned or notarized for macOS, they carry no Authenticode signature, Windows Defender has false-flagged them (#15874), and the Android archive alone is 82.9 MB.
  - Fallback if the build is blocked: take the official `llama-b12777-bin-*` archives, check them against the GitHub asset digest and `gh attestation verify`, then re-sign them ourselves.
  - Every binary and `ggml-cpu-*.so/.dll/.dylib` gets the desktop app's signing (Authenticode; codesign with hardened runtime and notarization).
  - It ships as the `llama-server` **runtime addon** (`api/addons-contract.md`): a release asset `bento-llama-server-<os>-<arch>` built by `scripts/build-addons.sh`, downloaded on demand into `<data_dir>/runtimes/llama-server/` and installed only when its SHA-256 matches the release `SHA256SUMS`. Base desktop and CLI packages stay slim; `BENTO_BUNDLE_LLAMA_SERVER=1` bundles it in the desktop installer as an `extraResource` next to `bento-sidecar` instead. Resolution order: `llama_server_path` (Advanced), `BENTO_LLAMA_SERVER_PATH`, the frozen sidecar's copy, the downloaded addon, `PATH` (`bento-adapters/src/runtime/llama_server_process.rs`). Docker compiles it with the same build script in a multi-stage build (`docker/engine.Dockerfile`, `LLAMA_SERVER_STAGE`).
- **OCR helper** (the text images contribute in v1): the `ocr` runtime addon, `bento-ocr-<os>-<arch>` built by `scripts/build-addons.sh`. It is a Rust binary (`apps/engine/crates/bento-ocr`) that ports RapidOCR 3.9.0's default pipeline: PP-OCRv6 small detection (DBNet post-processing, reading-order sort), the PP-OCR mobile v2.0 angle classifier and the multilingual PP-OCRv6 small recognizer (CTC; Spanish accents, ñ, €), run through ONNX Runtime (`ort` 2.0.0-rc.15, `load-dynamic`) from the library shipped in the addon folder: 1.31.1, 1.23.2 on macOS. Models come from the pinned RapidOCR wheel and are checked against their SHA-256; the binary uses at most 4 ONNX Runtime threads. Its command line and JSON are the former Python helper's (`api/addons-contract.md`), so `RapidOCRAdapter` is unchanged. The addon does not link libheif: HEIF/AVIF files get the unsupported exit code (build with `--features heif` to change that).
- **Integrity**: a **model manifest** is compiled into the engine (`apps/engine/crates/bento-infrastructure/src/models/manifest.json`, version-controlled, reviewed like code). It lists each file's URL list, size and SHA-256, plus the license SPDX id, the dims, the prefixes and the pooling. The file is streamed to `<data_dir>/models/<model_id>/<revision>/<file>.part` while the SHA-256 is computed, then fsynced and atomically renamed only when the hash matches. A mismatch deletes the part file. The worker re-verifies the size and an mtime marker on each start; it re-hashes fully only when they change. The `llama-server` binary is covered by `SHA256SUMS` (and by the installer's signature when bundled).
- **Model updates**: a new model or revision is a Bento release that changes the manifest. The app never auto-downloads a new model. When the installed revision is no longer in the manifest, Settings shows "Hay una versión nueva del modelo ({size})" with an update action. Search keeps using the installed model until the new one is downloaded, verified and has re-indexed (blue/green spaces, §Re-indexing). The old files are deleted only after that switch.

## Architecture

Dependency rules from `AGENTS.md` hold: the domain is pure, the application talks only to ports, and the adapters implement those ports.

Paths are under `apps/engine/crates/`:

```
bento-domain/src/smart_search.rs      EmbeddingSpace, ModelSpec, ModelFile, SmartSearchState/Status, transitions,
                                      chunking rules
bento-ports/src/models.rs             ModelCatalogPort, ModelDownloaderPort, ModelStorePort, EmbeddingRuntimePort
bento-ports/src/providers.rs          EmbeddingProviderPort → embed_query / embed_documents / embed_image (+ space)
bento-application/src/smart_search/   activation.rs (activate/pause/resume/retry/cancel/remove/status, update),
                                      runtime.rs (ensure server for the active space), reembed.rs (space migration)
bento-application/src/indexing/       embedding.rs: chunks + document prefix + batches; reindex.rs: space-aware;
                                      text.rs: document text without OCR (`text_extract`, TextExtractorPort)
bento-adapters/src/text/              plain.rs (encoding-safe text files), pdf.rs (PDFium text layer), composite.rs
bento-adapters/src/models/            http_downloader.rs (reqwest, Range resume, rate-limited progress),
                                      filesystem_store.rs (data_dir/models layout, .part, atomic rename, free space),
                                      manifest_catalog.rs (reads the embedded manifest.json)
bento-adapters/src/embeddings/        llama_cpp.rs (generic OpenAI-shape client: prefixes, batching, Matryoshka
                                      truncate + renormalise, multimodal content parts)
bento-adapters/src/runtime/           llama_server_process.rs (spawn/health/stop, Unix socket or 127.0.0.1 + random
                                      port, --api-key-file, --no-webui, --offline, threads = min(4, cores/2))
bento-adapters/src/search/sqlite_vec.rs  per-space tables, space filter on search and on synced vectors
bento-http/src/routes_smart_search.rs    GET status, POST activate|pause|resume|retry|cancel|update, DELETE model
bento-worker/src/                     handlers_models.rs, smart_search.rs: model_download + reembed job handlers;
                                      runtime owner
bento-infrastructure/src/models/      manifest.json, paths, licenses
```

- **Who runs llama-server**: the **worker** owns it. The worker tasks always run (in the same process as the API) on desktop, the CLI daemon and Docker, and they do the bulk embedding. It writes `<data_dir>/run/embedder.json` (mode 0600) with `{socket|port, api_key_file, space_id, pid, started_at}`. The API reads that file to embed queries and treats "missing or unhealthy" as "vector search unavailable", so search falls back to FTS and keeps working. A second server process would double the RAM. The worker restarts the server on crash with backoff (1 s → 60 s, 5 tries, then `error(runtime)`). It stops the server when smart search is turned off or the model is removed. The server never outlives the worker, even when the engine aborts: on Linux it gets SIGKILL when the engine dies (`PR_SET_PDEATHSIG`, forked from one long-lived thread because the signal follows the forking thread), on Windows it runs in a kill-on-close job object, and on macOS, which has neither, each launch records `run/embedder-<tag>.pid` (server and engine pids) so the next start stops a server whose engine is gone and whose command line still names `embedder-<tag>.key` (`runtime/tied_child.rs`, `LlamaServerProcess::reap_orphans`). Neither needs a restart: the worker follows the persisted status and the API re-reads the live `embeddings_provider` (`api/smart-search-contract.md` §Activation and removal while the processes run).
- **Server hardening**: bind to a Unix socket on Linux and macOS, and on Windows to `127.0.0.1` on a random free port. The per-launch API key goes in a 0600 file. Use `--no-webui`, `--offline` and `--embeddings`, with `--pooling` from the manifest and `-c`/`-ub` from the manifest (for example 2048/2048). Use `-np 1` and `child_environment()` (allowlisted env). Never log the request bodies.
- **Ports** (sketch):
  - `ModelCatalogPort.default() -> ModelSpec`, `.get(model_id, revision)`.
  - `ModelDownloaderPort.download(file: ModelFile, dest_part: Path, on_progress, should_stop) -> DownloadOutcome`. It resumes from `dest_part.stat().st_size` with `Range`, checks for `206` and `Content-Range`, and restarts from zero on `200` or when the ETag changes. It calls `check_safe_boundary()` between 4 MiB blocks, so Android budgets and pause work.
  - Network failures (measured 2026-11-27): a 30 s connect/read timeout ends a silent connection as `network`. The job then waits 1, 2, 4, 8, 16 and 32 s between attempts, and starts those waits over whenever an attempt received bytes. After an outage with no progress through all of them, the job goes back to the queue with its backoff (30 s, 60 s, then capped at 2 min for `model_download`; 25 attempts, about 72 min in total), and the status stays `waiting_network`. The cap keeps the resume within about 2 min of the network returning (uncapped doubling left it up to 32 min late). While waiting, "Reintentar ahora" (`retry`) runs the waiting job at once without spending an attempt. After the last attempt the status is `error(download)`; `retry` resumes from the `.part`.
  - `ModelStorePort.installed() / path_for(spec) / free_bytes() / remove(spec) / verify(spec)`.
  - `EmbeddingRuntimePort.ensure(spec, paths) -> EndpointInfo`, `.stop()`, `.health()`.
  - `EmbeddingProviderPort.space -> EmbeddingSpace`, `embed_query(text)`, `embed_documents(texts)`, `embed_image(path)` (raises `Unsupported` for text-only spaces).
- **Embedding space**: `EmbeddingSpace(id="<model_id>@<revision>/<dims>", dims, modalities)`. Every stored vector carries its `space_id`. Search only queries the active space. Synced `asset_index.embedding` gains `space` and is indexed only when it equals the local active space. Otherwise it is stored and indexed later, if the person switches to that space. Old peers that send only `provider` are treated as an unknown space.
- **Chunking**: documents become ≤ 512-token windows. Token counts are estimated conservatively: letters and spaces count 3 characters per token, and digits, CJK and punctuation count 1 token each. The measurement spike calibrated this against the server's `/tokenize`; the first rule, about 4 characters per token, under-counted Spanish by up to 1.8×. Windows are capped at 16 chunks per asset, the first pages first. Vectors go into `asset_embedding_chunks(space_id, asset_id, chunk_no, vector)`. An asset's search score is the best of its chunks. Images: OCR text plus filename/EXIF/album metadata as text in v1. Image pixels are embedded only when the active space is multimodal (§Images).
- **Document text without OCR**: a `text_extract` job (`TEXT_EXTRACT_PRIORITY` = 2: after thumbnails, before OCR and embeddings) reads the text a file already contains through `TextExtractorPort` (`bento-ports/src/providers.rs`) and stores it in `asset_text` with `source = "document"`, which FTS and the embedding text already read. No new table, no OCR, no rendering.
  - Plain text (`text/plain`, `text/markdown`, `text/csv`): at most 4 MiB read (`MAX_TEXT_FILE_BYTES`); a BOM wins (UTF-8/16/32), then strict UTF-8 (a sequence cut by the cap is dropped), then Windows-1252, then Latin-1. Content with more than 5 % control bytes is binary and yields no text. NULs are removed, newlines normalised.
  - PDF text layer (PDFium through `pdfium-render`, the whole text of each page; `PdfiumTextLayerExtractor`): at most 500 pages (`MAX_TEXT_LAYER_PAGES`). PDFium is loaded at run time when present (`scripts/build-engine.sh --pdfium`). A file PDFium cannot open fails the job with "The PDF could not be read" (no path in the error); an encrypted PDF yields no text.
  - Every document keeps at most 2,000,000 characters (`MAX_DOCUMENT_TEXT_CHARS`). Embedding chunking does not change (≤ 512-token windows, 16 chunks).
  - PDFs: a text layer with fewer than 16 non-blank characters per page on average (`usable_text_layer`) is not stored while OCR is enabled, so OCR reads the pages as before. When a text layer is stored, the OCR job skips the PDF. When both exist (OCR ran first, for example before the backfill) the text layer wins in FTS, in the embedding text and in sync snapshots. With OCR disabled any text layer is stored.
  - Text is published to peers like OCR text (`asset_index.ocr_text`/`pdf_pages`). Only this device's own files are read (`ai_indexing_allowed`), as for OCR. An original that is not on this device (evicted from the cache) is skipped.
  - Existing libraries: migration `0010_text_extraction_backfill` queues one `reindex {text_only: true}` when the device has own live text files or PDFs. It pages through them like any reindex and queues `text_extract`; each extraction that stores text queues the asset's embedding job (when embeddings are on and none is waiting), so its vectors are refreshed from the content. `POST /api/admin/reindex` queues `text_extract` too.
  - Android: plain text files are read there too (cheap, bounded, not in the deferred `indexing` job class). The Android engine does not bundle PDFium, so PDFs on Android are only indexed by OCR (ML Kit), as before.
  - Processing states: files without thumbnails (`.txt`) can go from `blob_stored` (and `metadata_extracted`, `thumbnail_pending`) straight to `ocr_pending`/`embedding_pending`, and the "ready" states may go to `failed_partial` when a later step fails for good.
- **Batching and CPU-safe defaults**: one embedding job per asset (`JobPriority.EMBEDDING` after thumbnails and OCR). Within a job, chunks are sent in batches of 8, with `worker_concurrency` 1. The `embedding_threads` setting (default `min(4, max(1, cores // 2))`) goes to `-t`. Indexing pauses while on battery below 20 % (existing `DeviceConditions` on Android; desktop `powerMonitor` through the existing power hook). Thumbnails, text extraction and OCR always run before embeddings.
- **Settings** (`bento-domain/src/settings_registry.rs`, `bento-application/src/settings.rs`):
  - `embeddings_provider` choices are `disabled | managed | custom | mock`. Legacy `jina` rows were migrated to `custom` if `jina_model_path` pointed to an existing file, otherwise to `disabled`.
  - `smart_search_model` (choice from the manifest, default the recommended model; hidden unless there is more than one).
  - Advanced (group `ai`, `advanced=True`): `custom_model_path` (renamed from `jina_model_path`; old env aliases `JINA_MODEL_PATH` and `BENTO_EMBEDDING_MODEL_PATH` kept), `custom_mmproj_path`, `custom_query_prefix`, `custom_document_prefix`, `custom_pooling`, `embedding_dimensions` (validated against the spec's Matryoshka list in `managed` mode), `llama_server_path`, `embedding_server_url` (external server; when set, Bento does not spawn one), and `embedding_threads`.
  - Runtime state (not settings): `smart_search_status` row (state, bytes, error code, space) in SQLite, exposed in `GET /api/smart-search` and folded into the existing `embeddings_state`/`model_available` fields for old clients.
- **Activity and repairs** (Rust engine): smart search progress appears in Activity (`GET /api/work/summary`, group `smart_search`) with real totals, rate and ETA. The only way to redo the index is Settings › Search › "Reparar el índice": "Completar lo que falta" (`missing_only`, shows `GET /api/admin/reindex/estimate`) or "Rehacer todo" (`all`, with its file count and time estimate). A repair in progress turns the button into "Reparación en curso · Detener" (`POST /api/admin/reindex/{repair_id}/cancel`); asking again returns the same repair. Contract: `docs/api/jobs-events-contract.md` §Activity.
- **Re-indexing when the model or dimensions change**: activating a new space creates its tables, then queues `reembed` (paged like `ReindexService`) for this device's own assets (`ai_indexing_allowed`) and, when `index_peer_assets` is enabled on desktop, eligible peer-device assets (proven via non-Telegram `asset_sources`, `api/peer-indexing-contract.md`). Until the new space reaches 100 %, or the person chooses "use it now", search keeps the old space. Then the active pointer flips atomically, the old space's rows are dropped, and its files are deleted. A dimension change through the Advanced setting is a new space too. Telegram-origin assets (`telegram_inbox`, `telegram_import`, `AssetSourceKind.TELEGRAM`) and peer assets without a non-Telegram source are never embedded locally.
- **Migrations** (one Alembic revision, `0009_smart_search`):
  - Add `space_id` to `asset_embeddings` (backfill `legacy:<provider>/<dims>`) and add the `asset_embedding_chunks` table.
  - Add `embedding_spaces(id, model_id, revision, dims, modalities, state, created_at, activated_at)` and `model_installs(model_id, revision, file, bytes_total, bytes_done, sha256, state, error_code, updated_at)`.
  - Rewrite the settings rows: `jina` → `custom`/`disabled`, `jina_model_path` → `custom_model_path`.
  - Legacy vectors stay readable under their legacy space. They are not deleted until the person activates a managed space.
  - `vec0` virtual tables are created at runtime per space (`asset_embedding_vec_<hash8>`), because their dimension is part of the DDL. The migration does not create them.
- **sqlite-vec** (D7): `sqlite-vec` (Apache-2.0/MIT dual) is the `sqlite-vec` crate, statically linked into the engine against rusqlite's bundled SQLite on every platform (`bento-adapters/src/search/sqlite_vec.rs`). When registration fails or `prefer_sqlite_vec` is off, an exact scan of the chunk rows returns the same top-k.

## Images (search photos by description)

Bento needs a permissive way to search images by meaning. It has two steps:

- **v1 (always on)**: images go through OCR text plus filename, album, folder, date and place, embedded as text in the default space. That adds no extra size. It covers screenshots, documents and receipts. It does not cover "perro en la playa" for a photo with no text.
- **v2 (opt-in "Buscar fotos por lo que muestran", a separate +555 MB download, shown only once text smart search is active)**: the EmbeddingGemma 2 `mmproj` is loaded into the same llama-server (`--mmproj`). Photos are embedded from their **preview** downscaled in memory to **≤ 512 px** (never the original; a preview that is only in the vault is downloaded into the cache first, `api/peer-indexing-contract.md`) into the **same vector space** as the text, so documents don't need re-embedding and one text query finds both. It is a second managed file with its own size, confirmation dialog, progress and remove action (`POST /api/smart-search/images/activate`, `DELETE /api/smart-search/images`).
  - Spike measured on 2026-12-08 (20 real previews, `llama.cpp b12777`, 4 threads): llama.cpp issue #30195 (image token blow-up) did not reproduce and is closed as a risk; raw 1600 px previews took ~21 s/photo (631–829 tokens, 1.72 GiB peak RSS), while downscaling to ≤ 512 px cut latency to **~1.6 s/photo** (81–92 tokens, **1.10 GiB peak RSS**) with matching Spanish/English retrieval quality (`0.69–0.76` cosine on matches vs `0.55–0.61` median on non-matches). Similarity floor recalibrated to `0.66` with `0.08` margin.

## Android decision

Android offers **query-only** search by meaning (D6, changed on 2026-12-30). The phone never embeds its library: a
desktop with the feature on embeds the files and publishes the vectors through `asset_index` ops, and the phone stores
them per space (`peer_vector_decision`). The phone only embeds the search query, in process.

- **Runtime.** llama.cpp (the same pinned `b12777` source as `llama-server`) is built as static libraries per ABI by
  `scripts/build-llama-embed.sh` and linked into `libbento_ffi.so` through the `bento-llama` crate (a small C shim and a
  safe Rust wrapper). `bento-adapters/src/runtime/in_process.rs` implements `EmbeddingRuntimePort` with it and publishes
  the endpoint `bento-inproc://embedder`, which `LlamaCppEmbeddingProvider` serves without HTTP. The activation flow,
  the endpoint file and the provider are the desktop ones; only `build_runtime` picks the in-process runtime when
  `platform == "android"`. There is no Kotlin bridge and no `exec`.
  - Why not a JNI library behind a Kotlin `EmbeddingBridge` (the earlier plan): two copies of the runtime contract, a
    JNI hop per query, and no host tests. Linking into the engine keeps one code path, tested on the host with a fake
    loader and, opt-in, with the real model (`BENTO_LLAMA_TEST_MODEL`).
- **Memory.** Weights are memory-mapped and not repacked (no `extra_bufts`): about 144 MB of private memory while
  loaded, against 292 MB with the repacked copy. Context 512 tokens, up to 4 threads. The model loads when the runtime
  starts and is released after 60 s without a query; the next query loads it again (about 1 s). The runtime supervisor
  runs only while the app is on screen (worker `full` mode); background drains never load it.
- **CPU.** arm64 is built for `armv8.2-a+dotprod` and the engine only loads the model when the CPU reports dotprod;
  x86_64 (emulators) at SSE4.2. Measured on host x86 against `llama-server`: cosine ≥ 0.99985 over 52 queries, p50
  31.7 ms; emulated armv8.2: cosine 0.99984. Q4/Q6 shift the query (min cosine 0.954/0.9975), so the phone uses the
  same Q8_0 file as desktops.
- **Gate.** `device_supported` in the status: the in-process model is linked and the CPU supported, and the phone has
  at least 5 GiB of RAM ("6 GB" phones). Otherwise Settings says why and activation answers
  `409 smart_search_device_unsupported`. Only the default model is offered (it must match the desktops').
- **Query only.** `embeds_documents("android") == false`: OCR and text extraction queue no embedding jobs, embedding
  jobs are no-ops, and `reembed` queues nothing, so a new space is complete at once and the status goes to `ready`.
  Removing the feature deletes the model but keeps the synced vectors (the phone could not rebuild them; the space
  janitor and the stop hook skip them). Visual search (`mmproj`) is never offered on the phone (`images: null`): it
  searches the photos a desktop described.
- **Download.** The same managed download, verification and states. The sheet states size and host and warns on
  mobile data; the person decides. No Wi-Fi-only job class is added for it.
- **Cost.** Static llama.cpp adds about 2-3 MB compressed per ABI to the APK. Still to confirm on real phones: query
  latency on a low-end core, load time, and no low-memory kill during a search session.

## Legal

Rule from `docs/legal/README.md`: the site pages are the source of truth. A change to the model, its source or the
runtime distribution updates these in the same change:

- `docs/legal/en/third-party-notices.md` and `docs/legal/es/avisos-de-terceros.md`, §Smart search: the managed model's
  name, publisher, license, source URL pinned to a commit and file hash; that Bento downloads it only when the person
  turns the feature on; `llama.cpp` (MIT) with its compiled-in components; `sqlite-vec` (Apache-2.0 OR MIT); the Gemma
  use-policy line (D2). The model's LICENSE (and NOTICE, if any) ships next to the downloaded file and Settings › Smart
  search shows it ("Ver licencia").
- `apps/site/src/privacy/index.html` and `apps/site/src/en/privacy/index.html`, row "Modelo de búsqueda inteligente
  (opcional)": the download host and what it receives.
- `apps/site/src/terms/index.html` and `apps/site/src/en/terms/index.html`, §9 Servicios de terceros: the model is
  third-party software under its own license, and its results are probabilistic.
- `apps/site/src/security/*`: the model file is pinned and SHA-256 verified; the embedding server listens only locally,
  on a Unix socket or loopback with a per-launch key.
- User guides: `docs/user/{es,en}/{primeros-pasos,getting-started,privacidad-y-seguridad,privacy-and-security}.md`.

## Deferred tracks

Each sits behind its own gate and is not part of the shipped default.

| Track                   | Scope                                                                                                                                                                | Gate                                                                                                                                                                                               |
| ----------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| image-meaning (desktop) | mmproj manifest entry, `--mmproj` launch option and `embed_image` with preview input in `bento-adapters/src/embeddings/**` + `bento-adapters/src/runtime/**`, an image `reembed` pass, the UI sub-switch (the fake server gains content-part image inputs) | D5. Spike done 2026-12-08 (§Images: #30195 did not reproduce, ~1.6 s/photo); quality check: ≥ 0.6 recall@10 on a 200-photo es/en labelled fixture kept outside the repo |

## Test strategy

No real AI providers, no network, no large files in the default suite:

- **Fake model host** (tokio listener in the `mod tests` of `bento-adapters/src/models/http_downloader.rs`): serves a 3 MB synthetic blob with `Range`/`206`/ETag. It injects drops at a byte offset, returns 200 when 206 was asked, 404 on the primary URL, a slow trickle, and a wrong body for the checksum test.
- The download tests cover resume after a kill, pause/resume, falling back to a second URL, a checksum mismatch deleting the part file, the free-space precheck, a cancel that leaves no residue, and remove freeing the bytes.
- **FakeLlamaServer** (`bento-adapters/src/runtime/fake_llama_server.rs`): a loopback or Unix-socket server speaking llama-server's `/health`, `/v1/embeddings` (string, string-array and content-part inputs) and `/tokenize`. It returns deterministic vectors from a hash of the prefix plus the text, and it checks the API key.
- **Fake llama-server binary** (`launcher` in the same module): the test binary re-runs itself as the server through the same process adapter. It tests argv (flags, socket, key file), readiness polling, crash/restart backoff, and stop on disable.
- Asymmetric prefixes are asserted on the wire. Chunk batching is asserted (batches of 8, ≤ n_ubatch).
- Space isolation: vectors from space A are never returned for space B, peer vectors from another space are not indexed, and the blue/green flip happens at 100 %.
- Migration tests run from 0008 with legacy jina rows and settings; sqlite-vec and the fallback return the same top-k.
- Domain: state-transition property tests (every illegal transition raises), chunker golden tests (es/en texts, CJK, emoji, 0-length), truncate+renormalise unit tests.
- Web: component tests for every state (confirmation sheet with size, license and host, keyboard-only activation and pause/resume, progressbar aria values, throttled live-region announcements, remove dialog focus return, error + retry per error code, locked state when env-controlled). Desktop: when `llama-server` is bundled, `verify-artifacts` checks its hash and the packaged smoke test runs `llama-server --version` (slim packages skip it; `scripts/build-addons.sh` smoke-tests the addon). Site: no `[[COMPLETAR` placeholders and the new privacy row present in es/en.
- One **opt-in** local test (the former Python `real_model` marker; not yet ported to the Rust engine) ran the real pinned GGUF and a real llama-server and recorded latency and recall on a 200-doc es/en fixture.
- An end-to-end API journey with the fake host and fake server goes activate, downloading, paused, resumed, verifying, starting, indexing, ready, vector hit, remove, disabled, with disk usage back to the baseline.

## Risks

| Risk | Mitigation |
|---|---|
| A pinned HF commit is deleted or gated, or HF throttles downloads | Manifest URL list ready for a mirror on Bento's GitHub release (D3); same hash for every URL |
| llama.cpp flags or API change between tags | Pin the tag; the fake server mirrors the pinned README; the opt-in real test before each bump |
| Old CPUs without AVX2 (or Windows ARM) | `GGML_CPU_ALL_VARIANTS` + backend-DL builds; `error(runtime)` with a clear message; the FTS search still works |
| Antivirus/Gatekeeper flags `llama-server` | Build and sign it ourselves; the addon installs only with a matching `SHA256SUMS` digest |
| RAM spikes on 8 GB machines during indexing | `-np 1`, `-c` ≤ 2048, batch 8, a threads cap; the server is not started while off |
| Mixed embedding spaces across devices | `space_id` on every vector and sync op; never index foreign spaces |
| Spanish quality lower than English | The research doc's model choice is weighted on MMTEB multilingual + Spanish evidence; the opt-in recall test has a Spanish fixture |
| License drift (model card changes license later) | The pin is to a commit; the LICENSE is copied at pin time into `bento-infrastructure/src/models/licenses/`; re-check at each bump |
| Gemma-terms obligations | D2; the notice and use-policy link shown before download |
| Long PDFs slow indexing | 16-chunk cap, first pages first, the indexing state is visible |

## Decisions (maintainer, 2026-11-26/27)

- **D1 — Default model: decided.** EmbeddingGemma 2 text Q8_0 (`ggml-org/embeddinggemma-2-GGUF` @`6ea3e3a309d12a4779cfda98b8c19800d2d5da71`, sha256 `2188ac1d…40b09135`, 310 MB, Apache-2.0) is the default. The fallback is Qwen3-Embedding-0.6B Q8_0 (@`370f27d7…`, sha256 `06507c7b…49c3e439`, 639 MB). The spike measurements support this: EG2 was better on quality, latency, throughput and RAM on this machine (research doc §Measured).
- **D2 — License posture: open.** Counsel must review the "Deployments must adhere to the Gemma Prohibited Use Policy" line on the EG2 card, and whether Bento's terms should link the policy. The older Gemma Terms of Use models (EmbeddingGemma-300m) stay excluded.
- **D3 — Download source: decided, Hugging Face only for now (2026-11-27).** The manifest lists only the Hugging Face URL pinned to a commit. The GitHub Releases mirror was never published, and its URL answered 404, so it was removed: during a stalled connection it cost each attempt a second 30 s timeout. Without a mirror, an HF outage only delays activation (the download waits, retries for about 72 min, then offers Retry and resumes from the `.part`); installed models keep working offline, and normal search is unaffected. Publish the mirror (a release asset with the Apache-2.0 text, same hash) and add its URL back when users report HF blocked on their network, or before a wide launch as insurance against the repo being deleted. The downloader still supports several URLs.
- **D4 — Binary distribution: decided.** Bento builds `llama-server` itself (§Distribution) and ships it as an on-demand runtime addon verified against the release `SHA256SUMS`; it can also be bundled in the desktop installer. Bento never downloads third-party executables.
- **D5 — Image search: decided.** Text only for now (OCR + metadata through the text model). Photo search by pixels uses the EG2 mmproj as an opt-in add-on; the image-meaning spike passed on 2026-12-08 (llama.cpp #30195 did not reproduce, ~1.6 s/photo at ≤ 512 px). SigLIP2 on ONNX stays plan B. No captioning.
- **D6 — Android: decided, query-only (2026-12-30; replaces "off").** The maintainer asked for search by meaning on Android. The phone embeds only the query with llama.cpp linked into the engine, and searches the vectors desktops publish (§Android).
- **D7 — sqlite-vec: decided, bundled.** The `sqlite-vec` crate is statically linked into the engine on every platform. The exact-scan fallback stays for load failures.
- **D8 — Defaults: decided.** Onboarding suggests smart search, like OCR, on machines with ≥ 4 cores and ≥ 8 GiB RAM (`suggest_in_onboarding`). The first-run flow shows the suggestion on its last step (`SmartSearchSuggestion.tsx` in `FirstRun.tsx`). It is **never enabled without the person's consent**: the suggestion opens the same confirmation sheet with size, host and license, and nothing downloads until "Descargar y activar".
- **D9 — Matryoshka dims: decided, 768** (maintainer, 2026-11-27; supersedes the 2026-11-26 choice of 512). EG2 runs at its native 768 dimensions (`default_dims: 768` in the manifest, `DEFAULT_EMBEDDING_DIMENSIONS = 768`). 512, 256 and 128 stay available as truncations with re-normalisation (`embedding_dimensions`, Advanced).
  - Evidence: the real-model pass (2026-11-26), 30 cross-language queries: recall@5 0.983 and MRR 0.983 at 768, against 0.950 and 0.930 at 512. 3 queries rank worse at 512 and none better (es→en «informe trimestral de ingresos» drops from rank 2 to 14). The measurement spike had shown the same single-direction loss on one es→en query. This is the "consistent cross-language gap" the 512 decision named as the reason to move.
  - Cost: vectors take 1.5× the space (3 KiB instead of 2 KiB per chunk, up to 16 chunks per file, plus the same again in the `vec0` table): about 96 KiB instead of 64 KiB for a 16-chunk document. Embedding a query or a chunk costs the same (the server computes 768 dims either way); a vector scan reads 1.5× the bytes.
  - Existing installs: another dimension is another embedding space. A device activated at 512 keeps serving its `…/512` space (status, model updates and the runtime keep the installed dims), and nothing rewrites its tables. Moving it to 768 is a new space built by the blue/green re-embed path (§Re-indexing), never an in-place change. No release shipped with 512.
  - History: the measurement spike (42 queries) measured 0.995 → 0.971 recall@5 and 0.988 → 0.978 MRR from 768 to 512, all of it from one cross-language query, and recommended keeping 512 until a larger cross-language set was measured.
