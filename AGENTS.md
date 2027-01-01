# Agent guide

Rules for AI coding agents working in this repository, and a quick reference for humans. Human contributors: start with
[CONTRIBUTING.md](CONTRIBUTING.md). Docs index: [docs/README.md](docs/README.md).

## Architecture

- Modular monolith: one engine process (HTTP API and worker as tokio tasks), the `web` UI, plus the Electron
  `desktop` host. The only hosted components are the pairing relay (`apps/relay`), which keeps nothing but sealed
  phone sign-in requests (10 minutes) and push addresses, and the site's Pages Functions (`apps/site/functions`:
  Bento Cloud waitlist, usage statistics receiver and the encrypted photos behind public links).
- One backend: the Rust engine, a Cargo workspace in `apps/engine` with hexagonal crates (`bento-domain`,
  `bento-ports`, `bento-adapters`, `bento-application`, `bento-infrastructure`, `bento-http`, `bento-worker`,
  `bento-cli`, `bento-ffi`, plus the `bento-ocr` addon). Desktop runs it as the `bento-sidecar` binary; Android
  embeds it through `bento-ffi` (uniffi).
- Dependency direction, enforced by the crate dependency graph: `http/worker/cli/ffi -> infrastructure ->
  application/adapters`, `application -> ports -> domain`, `adapters -> ports`; `bento-domain` depends on no other
  Bento crate and does no IO.
- Every external system (Telegram, OCR, embeddings, ffmpeg, filesystem) sits behind a port and an adapter.
- No business rules in axum handlers or React components.
- Do not duplicate helpers, constants, stores, API clients, DTOs, domain entities or primitives; reuse what exists.
- Contracts live in `docs/architecture/` and `docs/api/`. Update them in the same change that alters behavior.
  Overview: `docs/dev/architecture.md`.

## Public domain

- The public domain is `https://bentocloud.app`: landing site (`apps/site`, `"origin"` in `apps/site/site.config.json`),
  `BENTO_PUBLIC_SITE_URL` (pairing `/join#...` links) and any new public URL.
- Do not invent other domains or subdomains. The hosted relay keeps its own Workers URL.
- Tests use `bento.example` (reserved for examples), never the real domain.

## Stack

- Backend: Rust (edition 2024), tokio, axum, rusqlite (bundled SQLite, FTS5) + sqlite-vec, grammers (MTProto, reads the
  Telethon session format), serde, RustCrypto (AES-GCM, HKDF, x25519), ed25519-dalek (shared-space signatures), spake2, notify, tracing, clap. Built with Cargo.
- Worker: same process (`bento-worker`), SQLite persistent queue, controlled concurrency, retry/backoff.
- Web: React 19 + Vite + TypeScript + Tailwind 4 + Radix. There is no TanStack Query and no virtualization library;
  do not assume them.
- Desktop: Electron. Relay: Cloudflare Workers + SQLite-backed Durable Objects, TypeScript, Wrangler, Vitest.
- Android: Kotlin, Jetpack Compose + Material 3 (Bento tokens, no dynamic color), the Rust engine (`bento-ffi`) via
  uniffi + JNA, Hilt, Navigation 3, Paging 3, WorkManager, OkHttp + kotlinx.serialization, Coil 3, Media3,
  CameraX + ML Kit, Roborazzi.
  See `docs/architecture/android-runtime.md`.
- AI Lite: the `bento-ocr` OCR addon (ONNX Runtime with the PaddleOCR models) and a managed GGUF embedding model
  served by a bundled llama.cpp `llama-server`; mock and disabled providers. See `docs/design/smart-search.md` and
  `docs/research/embedding-models-2026.md`.
- Media: ffmpeg, the `image` crate, kamadak-exif, libheif (desktop/CLI), pdfium-render, resvg (SVG thumbnails and OCR).
- Do not introduce a new framework, state library, ORM, queue, vector DB or design system without updating
  `docs/architecture/` first.

## Docs retrieval

Before coding against an external API or library (tokio, axum, rusqlite, grammers/MTProto, RustCrypto crates,
sqlite-vec, ONNX Runtime, llama.cpp, Vite, Tailwind, Electron, Cloudflare Workers/Durable Objects, Docker Compose,
Android libraries), read its current official docs or the pinned package docs. Avoid blog posts. Note any important
version assumption in the PR.

## Commands

```sh
make lint                       # rustfmt + Biome, check only
make clippy                     # cargo clippy on the engine (not a CI gate yet)
make format                     # rustfmt + Biome, fix
make test                       # engine (cargo test), web, desktop, relay and tooling tests
make pre-commit-install         # commit-time hooks (rustfmt, biome)
scripts/local-ci.sh --light     # all non-Android components
scripts/local-ci.sh --merge     # light + fast Android checks
scripts/local-ci.sh --full      # merge + emulator journeys (maintainers)
```

GitHub Actions runs CI on every pull request and push to `main`; the aggregate `CI result` check is required to merge
([docs/dev/ci.md](docs/dev/ci.md)). `scripts/local-ci.sh` reproduces those checks locally, plus benchmarks
([docs/dev/local-ci.md](docs/dev/local-ci.md)). The Android emulator journeys run in `android-journeys.yml`, and those
Actions runs are the evidence a signed release needs; a local `--full` PASS is only a fallback
([docs/dev/releasing.md](docs/dev/releasing.md)).

## Style

- Rust: edition 2024, small modules, ports as traits injected as `Arc<dyn Port>`, async at IO boundaries, `Result`
  instead of panics for expected failures. Formatted by rustfmt, linted by clippy. No `unsafe` (workspace lint).
- Repo tooling (`scripts/`): TypeScript run by Bun, with `bun test` tests.
- TypeScript: strict types, feature folders, query/data hooks separate from UI components; kebab-case route paths.
  Formatted and linted by Biome.
- Line width is 120 everywhere. Keep comments sparse and useful.

## Testing

- Write tests in the same change as the code.
- Engine tests run with `cargo test` (`make engine-test`): `#[cfg(test)]` modules next to the code and
  `crates/<crate>/tests/*.rs`.
- Domain and application tests must not need SQLite, Telegram, OCR, embeddings, ffmpeg or Docker.
- Adapter tests may use temporary SQLite/filesystem or fakes. API tests (`bento-http/tests`) build the axum app in
  process over a temporary data dir and send requests with `tower::ServiceExt::oneshot`.
- UI tests cover components and critical journeys without real AI providers. Automated tests never touch real Telegram
  (use the `fake` backend).
- Android Roborazzi goldens (`apps/android/**/screenshots/**/*.png`) are tracked with Git LFS: run `git lfs install`
  before cloning.

## i18n, a11y, security, performance

- User-facing strings go through the frontend i18n dictionary (and the Android resources). Spanish is the default locale;
  add English in the same change.
- UI must be keyboard navigable, screen-reader labeled, with visible focus.
- Bind local services to localhost by default. Never log secrets, Telegram sessions, login tokens, recovery codes,
  pairing codes or keys.
- Signing keys (release SSH key, update-manifest key, Android keystore, any Apple/Windows certificate) never go into
  GitHub Actions. Signing happens on a maintainer's machine; Actions builds are unsigned.
- Everything that leaves the device (Telegram, relay, public links) is end-to-end encrypted ([docs/architecture/telegram-first.md](docs/architecture/telegram-first.md)).
  The one exception is usage statistics: a closed list of content-free counters, documented field by field in
  [docs/user/en/telemetry.md](docs/user/en/telemetry.md). Adding a field means updating that page (both languages),
  the privacy policy and `apps/site/server/telemetry.js` in the same change.
- Validate upload paths, file names, MIME handling, and archive/path traversal cases.
- Lists and search results use thumbnails or previews, never original blobs.
- Worker defaults are CPU-safe: concurrency 1, small OCR/embedding batches, thumbnails before OCR/embeddings.

## Commits and PRs

Small, focused changes. PRs are squash-merged (mechanical multi-commit PRs are fast-forwarded) once the CI checks
are green. Commits carry a DCO sign-off (`git commit -s`), which CI checks. Do not bump `VERSION`.

Commit messages: `type(scope)emoji: imperative summary` (≤ 72 chars, no final period, scope optional), then optional
`* ` bullets with the concrete changes. Example: `fix(sync)🐛: resume uploads after a dropped connection`.
