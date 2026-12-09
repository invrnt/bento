# Repo Structure

Bento is a monorepo. One backend, the Rust engine in `apps/engine`, serves the HTTP API, the worker, the CLI and the Android and desktop hosts; there is no second backend implementation.

```txt
apps/
  engine/         Backend (Rust, Cargo workspace): HTTP API, worker, CLI, desktop sidecar and Android engine
    Cargo.toml, Cargo.lock, rustfmt.toml
    contracts/    openapi.json (the HTTP contract the engine serves)
    conformance/  wire-format and crypto test vectors
    crates/
      bento-domain/ bento-ports/ bento-application/ bento-adapters/ bento-infrastructure/
      bento-http/ bento-worker/ bento-cli/ bento-ffi/ bento-ocr/
  web/            React + Vite + TypeScript frontend
    src/
      app/ api/ components/ features/ i18n/ lib/ routes/ styles/ test/
  desktop/        Electron host (main, preload, shared) that supervises the engine sidecar (bento-sidecar)
    forge.config.cjs
    src/{main,preload,shared}
    resources/ scripts/ tests/
  android/        Kotlin + Compose app embedding the Rust engine (bento-ffi) via uniffi
    app/ core/ feature/ baselineprofile/ benchmark/ smoke/
    build-logic/ config/ scripts/
    core/{api,background,data,designsystem,engine,strings,testing,update}
    feature/{activity,collections,devices,files,onboarding,pairing,photos,recovery,search,settings,share,viewer}
  relay/          Stateless pairing relay (Cloudflare Worker + Durable Object)
  site/           Public landing site (bentocloud.app)
docs/
  user/           End-user guides
  dev/            Contributor guides (local CI, Android notes)
  legal/          Privacy, terms
  desktop/        Desktop distribution notes
  architecture/   System design and binding technical contracts
  api/            HTTP and wire contracts
  product/        Product specifications
  design-system/  Brand, tokens, primitives, Android design
  design/         Feature design documents
  testing/        Test layers, merge gates, journeys
  research/       Model research and dated measurement reports
  security/       Security reviews
scripts/
  local-ci.sh     Local CI gate (see testing/merge-gates.md)
  doctor/ setup/ seed/ smoke/ install/ release/ benchmark/ spikes/ fixtures/ readme/ lib/   (TypeScript, run by Bun)
  build-engine.sh, build-android-engine.sh, build-libheif.sh, build-addons.sh, build-llama-server.{sh,ps1}
docker/
  engine.Dockerfile
  web.Dockerfile
packaging/
  arch/PKGBUILD
docker-compose.yml
Makefile
.env.example
biome.json                TypeScript/JSON lint and format (Biome)
package.json              Root tooling only (Biome); not an application workspace
.gitattributes            Git LFS rules for Android screenshot goldens
.pre-commit-config.yaml   rustfmt and Biome hooks; engine, tooling and web tests on push
README.md  CONTRIBUTING.md  SECURITY.md  CODE_OF_CONDUCT.md  CHANGELOG.md  VERSION  LICENSE
```

Desktop packaging output goes under the ignored `dist/desktop/`. The packaged `bento-sidecar` is built from `apps/engine` (`bento-cli` crate); Cargo output goes under the ignored `apps/engine/target/`.

Roborazzi screenshot goldens (`apps/android/**/screenshots/**/*.png`) are stored in Git LFS; run `git lfs install` before cloning. `make doctor` and `scripts/local-ci.sh` check for it.

## Engine Crates

- `bento-domain`: pure entities, value objects, enums, domain errors, codecs. No IO, no other Bento crate.
- `bento-ports`: traits for repositories, blob stores, OCR, embeddings, thumbnails, jobs, encryption, manifest journal,
  Telegram, sync.
- `bento-application`: use cases and coordination services.
- `bento-adapters`: concrete adapters that implement ports; `db/` owns the SQLite `Database`, `schema.sql` and the
  embedded catalog migrations.
- `bento-infrastructure`: composition root (`services.rs`), settings, runtime, model manifest, storage pipeline wiring.
- `bento-http`: axum routers (`routes_*.rs`), request guard, OpenAPI export.
- `bento-worker`: job dispatch loops and handlers, run as tokio tasks in the engine process.
- `bento-cli`: the `bento` CLI and its profile daemon, and `bento-sidecar` (the desktop launcher: `api`, `worker`,
  `migrate`, `probe`) with the desktop-mode security middleware.
- `bento-ffi`: the Android engine (uniffi `cdylib`).
- `bento-ocr`: the desktop OCR addon binary (ONNX Runtime with the PaddleOCR models).

Tests live next to the code (`#[cfg(test)]` modules) and in each crate's `tests/` directory.

## Frontend App

- `app/`: app bootstrap, providers, router shell.
- `api/`: generated or hand-written typed API client and query hooks.
- `components/`: shared primitives only.
- `features/`: feature modules: `account`, `activity`, `albums`, `devices`, `documents`, `drive`, `favorites`, `import`, `jobs`, `onboarding`, `pairing`, `photos`, `quicklook`, `recovery`, `search`, `settings`, `share`, `trash`.
- `i18n/`: locale dictionaries and string helper.
- `routes/`: route modules mapping to user surfaces.
- `styles/`: Tailwind entry and design token CSS variables.

## Root Files

- `docker-compose.yml`: service graph and volumes.
- `Makefile`: `dev`, `up`, `down`, `logs`, `doctor`, `seed`, `test`, `lint` (check only), `format` (fix), `clippy`, `engine-build`, `engine-test`, plus desktop, smoke and release targets.
- `.env.example`: safe defaults with `STORAGE_BACKEND=local`.
- Root `README.md`: user setup, commands, architecture summary, limitations.
- `apps/engine/rustfmt.toml`, `biome.json`, root `package.json`: lint/format tooling (line width 120). `make lint` runs `cargo fmt --check` and Biome; `make format` applies fixes; `make clippy` lints the engine.
