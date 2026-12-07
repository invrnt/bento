# Agent guide

Rules for AI coding agents working in this repository, and a quick reference for humans. Human contributors: start with
[CONTRIBUTING.md](CONTRIBUTING.md). Docs index: [docs/README.md](docs/README.md).

## Architecture

- Modular monolith with separate runtime processes: `api`, `worker`, `web`, plus the Electron `desktop` host. The only
  hosted component is the stateless pairing relay (`apps/relay`).
- One backend Python package: `apps/api/src/bento` (API and worker). Android embeds it through Chaquopy.
- Dependency direction: `interfaces -> application -> domain`, `adapters -> ports`, `infrastructure -> adapters`;
  `domain` imports nothing external.
- Every external system (Telegram, OCR, embeddings, ffmpeg, filesystem) sits behind a port and an adapter.
- No business rules in FastAPI endpoints or React components.
- Do not duplicate helpers, constants, stores, API clients, DTOs, domain entities or primitives; reuse what exists.
- Contracts live in `docs/architecture/` and `docs/api/`. Update them in the same change that alters behavior.
  Overview: `docs/dev/architecture.md`.

## Public domain

- The public domain is `https://bentocloud.app`: landing site (`apps/site`, `"origin"` in `apps/site/site.config.json`),
  `BENTO_PUBLIC_SITE_URL` (pairing `/join#...` links) and any new public URL.
- Do not invent other domains or subdomains. The hosted relay keeps its own Workers URL.
- Tests use `bento.example` (reserved for examples), never the real domain.

## Stack

- Backend: Python 3.12+, FastAPI, SQLAlchemy 2, Alembic, Pydantic, Telethon 1.x (MTProto), cryptography, spake2, segno,
  watchdog, websockets, Uvicorn, pytest. Managed with uv.
- Worker: same package, SQLite persistent queue, controlled concurrency, retry/backoff.
- Web: React 19 + Vite + TypeScript + Tailwind 4 + Radix. There is no TanStack Query and no virtualization library;
  do not assume them.
- Desktop: Electron. Relay: Cloudflare Workers + SQLite-backed Durable Objects, TypeScript, Wrangler, Vitest.
- Android: Kotlin, Jetpack Compose + Material 3 (Bento tokens, no dynamic color), Chaquopy, Hilt, Navigation 3,
  Paging 3, WorkManager, OkHttp + kotlinx.serialization, Coil 3, Media3, CameraX + ML Kit, Roborazzi.
  See `docs/architecture/android-runtime.md`.
- AI Lite: RapidOCR and a managed GGUF embedding model served by a bundled llama.cpp `llama-server`; mock and disabled
  providers. See `docs/design/smart-search.md` and `docs/research/embedding-models-2026.md`.
- Media: ffmpeg, Pillow or pyvips, pypdfium2 or equivalent.
- Do not introduce a new framework, state library, ORM, queue, vector DB or design system without updating
  `docs/architecture/` first.

## Docs retrieval

Before coding against an external API or library (FastAPI, SQLAlchemy 2, Alembic, Telethon/MTProto, cryptography,
sqlite-vec, RapidOCR, llama.cpp, Vite, Tailwind, Electron, Cloudflare Workers/Durable Objects, Docker Compose,
Android libraries), read its current official docs or the pinned package docs. Avoid blog posts. Note any important
version assumption in the PR.

## Commands

```sh
make lint                       # Ruff + import-linter + Biome, check only
make format                     # Ruff + Biome, fix
make test                       # backend, web and desktop tests
make pre-commit-install         # commit-time hooks (ruff, biome)
scripts/local-ci.sh --light     # all non-Android components
scripts/local-ci.sh --merge     # light + fast Android checks
scripts/local-ci.sh --full      # merge + emulator journeys (maintainers)
```

GitHub Actions runs CI on every pull request and push to `main`; the aggregate `CI result` check is required to merge
([docs/dev/ci.md](docs/dev/ci.md)). `scripts/local-ci.sh` reproduces those checks locally and runs what Actions does
not: Android emulator journeys, benchmarks and the PASS evidence a signed release needs
([docs/dev/local-ci.md](docs/dev/local-ci.md)).

## Style

- Python: typed, small modules, explicit ports, async at IO boundaries; snake_case modules. Formatted and linted by Ruff.
- TypeScript: strict types, feature folders, query/data hooks separate from UI components; kebab-case route paths.
  Formatted and linted by Biome.
- Line width is 120 everywhere. Keep comments sparse and useful.

## Testing

- Write tests in the same change as the code.
- Domain and application tests must not need SQLite, Telegram, OCR, embeddings, ffmpeg or Docker.
- Adapter tests may use temporary SQLite/filesystem or fakes. API tests use FastAPI TestClient with dependency overrides.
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
- Everything that leaves the device (Telegram, relay) is end-to-end encrypted ([docs/architecture/telegram-first.md](docs/architecture/telegram-first.md)).
- Validate upload paths, file names, MIME handling, and archive/path traversal cases.
- Lists and search results use thumbnails or previews, never original blobs.
- Worker defaults are CPU-safe: concurrency 1, small OCR/embedding batches, thumbnails before OCR/embeddings.

## Commits and PRs

Small, focused changes. PRs are squash-merged (mechanical multi-commit PRs are fast-forwarded) once the CI checks
are green. Commits carry a DCO sign-off (`git commit -s`), which CI checks. Do not bump `VERSION`.
