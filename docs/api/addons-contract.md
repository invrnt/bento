# Runtime Addons Contract

Contract for the optional runtime addons that slim desktop and CLI packages download on demand: the OCR helper (`ocr`),
the `llama-server` binary used by Smart Search (`llama-server`) and the two analyzers of People: faces (`faces`) and cats
and dogs (`pets`).

The code lives in `apps/engine/crates/bento-adapters/src/runtime/addon_manager.rs` (`RuntimeAddonManager`, tests in
its `mod tests`) and the routes in `apps/engine/crates/bento-http/src/routes_addons.rs`. The code is the source of
truth when this page and the code disagree.

## Endpoints

All endpoints are loopback-only like the rest of the API.

| Method and path | Effect | Errors |
|---|---|---|
| `GET /api/addons` | `{items: [AddonStatus]}` for `ocr`, `llama-server`, `faces` and `pets`, in that order | — |
| `POST /api/addons/{id}/install` | Starts a background install and returns the current status at once (`downloading`, or the existing status when already installed or already installing). Poll `GET /api/addons` for progress | `404 addon_not_found` |
| `DELETE /api/addons/{id}` | Deletes `<data_dir>/runtimes/<id>/` and returns the resulting status. Builtin and bundled runtimes are not touched, so the status may stay `ready` | `404 addon_not_found` |

`404` body: `{"error": {"code": "addon_not_found", "message": "Unknown addon: <id>"}}`.

The CLI exposes the same operations as `bento addons list|install|remove`.

### `AddonStatus` body

```json
{
  "id": "llama-server",
  "installed": false,
  "state": "downloading",
  "source": "none",
  "bytes_done": 1048576,
  "bytes_total": 52428800,
  "error": null
}
```

- `state`: `not_installed`, `downloading`, `verifying`, `ready`, `error`. `error` carries a short message (at most
  240 characters) in `error`; it is kept until a later install succeeds or the addon is removed.
- `source`: `none` (not installed), `builtin` (OCR in-process; the Rust engine never reports it), `bundled`
  (`llama-server` shipped with the app or found on the system), `downloaded` (installed by this manager).
- `bytes_total` is the `Content-Length` when the server sends one, else the bytes received so far.

## Archives

`addon_archive_name(id)` picks the platform archive; `<os>` is `linux`, `darwin` or `win32` and `<arch>` is `x64` or
`arm64`. Windows uses `.zip`, every other platform `.tar.gz`.

| Addon | Archive | Executable inside |
|---|---|---|
| `ocr` | `bento-ocr-<os>-<arch>.<ext>` | `bento-ocr` (`bento-ocr.exe` on Windows) |
| `llama-server` | `bento-llama-server-<os>-<arch>.<ext>` | `llama-server` (`llama-server.exe` on Windows) |
| `faces` | `bento-faces-<os>-<arch>.<ext>` | `bento-faces` (`bento-faces.exe` on Windows) |
| `pets` | `bento-pets-<os>-<arch>.<ext>` | `bento-pets` (`bento-pets.exe` on Windows) |

Archives are built by `scripts/build-addons.sh` and published as release assets next to a `SHA256SUMS` file.

The OCR archive holds one `bento-ocr/` folder: the `bento-ocr` binary (crate `apps/engine/crates/bento-ocr`), the
ONNX Runtime library it loads at run time (`libonnxruntime.so`, `libonnxruntime.dylib` or `onnxruntime.dll`),
`models/` with the three PaddleOCR ONNX models, `licenses/` and `bento-ocr.json` (pins). The binary finds the runtime
and the models next to itself (`BENTO_OCR_MODELS_DIR` and `BENTO_OCR_ONNXRUNTIME` override that for development; the
engine starts the helper with a cleared environment, so installs never use them).

Helper contract (used by `RapidOCRAdapter` in `bento-adapters/src/ocr/rapid.rs`): `bento-ocr <image>` prints
`{"lines": [{"text": ..., "confidence": ...}]}` and exits 0; a missing file prints `{"error": "file_not_found",
"lines": []}` with exit 2; a file the image allowlist does not identify prints `{"error": "unsupported_image",
"lines": []}` with exit 3; any other failure exits 1 with a message on stderr. `bento-ocr --check` loads everything
and prints `{"status": "ok"}`. The engine kills a run after 120 s.

The faces archive holds one `bento-faces/` folder with the same layout: the `bento-faces` binary (crate
`apps/engine/crates/bento-faces`), the same ONNX Runtime library, `models/` with YuNet 2026may (MIT) and SFace 2021dec
(Apache-2.0), `licenses/` and `bento-faces.json` (pins). Overrides: `BENTO_FACES_MODELS_DIR`, `BENTO_FACES_ONNXRUNTIME`;
`BENTO_FACES_BINARY_PATH` points the engine at another executable (development and tests).

Helper contract (used by `FaceAddonAnalyzer` in `bento-adapters/src/people.rs`): `bento-faces --batch` loads the
models once, then reads one image path per line on stdin and answers one JSON line per path, in order:
`{"faces": <asset_index.faces field>}` (`api/people-contract.md`), or `{"error": "unreadable"}` for a file it cannot
decode. Closing stdin ends it with exit 0. The engine gives each photo 30 s and kills the helper when one takes longer.
`bento-faces --check` loads everything and prints `{"status": "ok"}`. With People on, desktop installs this addon in
the background the first time there are photos to analyze, and tries again after 6 hours when the install fails.

The pets archive holds one `bento-pets/` folder with the same layout: the `bento-pets` binary (a second binary of
`apps/engine/crates/bento-faces`), the same ONNX Runtime library, `models/` with RF-DETR nano and AvitoTech's DINOv2-small
for animal identification (both Apache-2.0, 8-bit; [`research/pet-models-2027.md`](../research/pet-models-2027.md)),
`licenses/` and `bento-pets.json` (pins). It is an addon of its own because an installed addon is never updated in place:
a device that already has `faces` would never get the pet models, and having the addon is how the engine knows it can look
for pets. Overrides: `BENTO_PETS_MODELS_DIR`, `BENTO_PETS_ONNXRUNTIME`; `BENTO_PETS_BINARY_PATH` points the engine at
another executable (development and tests).

Helper contract: `bento-pets --batch` works like `bento-faces --batch` and answers `{"pets": <asset_index.pets field>}`
(`api/people-contract.md`) or `{"error": "unreadable"}`, one flushed line per path, in order; blank lines are skipped. The
items come largest first. `bento-pets --check` loads everything and prints `{"status": "ok"}`; `bento-pets <image>` prints
the `{"pets": ...}` line of one image. Without arguments it prints the usage to stderr and exits 0; any failure (no models,
a missing image, a model that cannot run) exits 1 with a message on stderr.

## Download and verification

- Base URL: `https://github.com/invrnt/bento/releases/latest/download`, overridden by `BENTO_ADDONS_BASE_URL`. The
  manager fetches `<base>/SHA256SUMS` and `<base>/<archive>`.
- The checksum is mandatory. With no explicit digest (the `expected_sha256` argument of `RuntimeAddonManager.install`;
  the HTTP route never passes one), the manager reads the digest from `SHA256SUMS` **before** requesting the archive.
  When `SHA256SUMS` cannot be fetched, answers non-`200`, or has no entry for the archive, the install ends in `error`
  with `No SHA-256 checksum published for <archive>; refusing to install` and the archive is never downloaded.
- `SHA256SUMS` uses the `sha256sum` format (`<hex>  <name>`, optional `*` before the name). Digests compare
  case-insensitively. A mismatch ends in `error` with `Downloaded addon failed SHA-256 verification`.
- Size cap: `MAX_ADDON_ARCHIVE_BYTES` (1 GiB). A larger `Content-Length`, or more streamed bytes than the cap, ends in
  `error` before the rest is written.
- Failures are logged at warning level with the addon id and archive name only.

## Install location

- Staging happens in `<data_dir>/runtimes/.tmp-<id>-*`, always deleted afterwards.
- Extraction rejects absolute paths, `..` components and links that escape the staging directory (tar uses the
  `data` filter).
- The executable is marked executable (not on Windows) and an `addon.json` (`id`, `archive`, `sha256`, `installed_at`)
  is written next to it.
- The result is swapped into `<data_dir>/runtimes/<id>/` atomically: an existing directory moves to
  `<data_dir>/runtimes/.old-<id>` and is deleted after the move.
- `BENTO_OCR_BINARY_PATH` still takes precedence over a downloaded OCR helper.
