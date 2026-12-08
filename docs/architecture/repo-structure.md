# Repo Structure

Bento is a monorepo. One backend Python package serves the HTTP API, the worker, the CLI and the Android and desktop hosts; there is no second backend implementation.

```txt
apps/
  api/            Backend package (Python): FastAPI, worker, CLI, desktop and Android entrypoints
    pyproject.toml, alembic.ini, uv.lock
    migrations/   Alembic migrations
    packaging/    Sidecar packaging
    scripts/
    src/bento/
      domain/ ports/ application/ adapters/ infrastructure/
      interfaces/
        http/ worker/ cli/ desktop/ android/ ocr_helper/
    tests/
      unit/ integration/ api/ cli/ e2e/ smoke/ fakes/ fixtures/
  web/            React + Vite + TypeScript frontend
    src/
      app/ api/ components/ features/ i18n/ lib/ routes/ styles/ test/
  desktop/        Electron host (main, preload, shared) that supervises the backend sidecar
    forge.config.cjs
    src/{main,preload,shared}
    resources/ scripts/ tests/
  android/        Kotlin + Compose app embedding the backend via Chaquopy
    app/ core/ feature/ baselineprofile/ benchmark/ smoke/
    build-logic/ config/ python-wheels/ scripts/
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
  doctor/ setup/ seed/ smoke/ install/ release/ benchmark/ spikes/ pre_commit/ fixtures/ readme/
  build-addons.sh, build-llama-server.{sh,ps1}
docker/
  api.Dockerfile
  web.Dockerfile
packaging/
  arch/PKGBUILD
docker-compose.yml
Makefile
.env.example
ruff.toml                 Python lint and format (Ruff)
biome.json                TypeScript/JSON lint and format (Biome)
package.json              Root tooling only (Biome); not an application workspace
.gitattributes            Git LFS rules for Android screenshot goldens
.pre-commit-config.yaml   Ruff, Biome and backend test hooks
README.md  CONTRIBUTING.md  SECURITY.md  CODE_OF_CONDUCT.md  CHANGELOG.md  VERSION  LICENSE
```

Desktop packaging output goes under the ignored `dist/desktop/`. Packaged Python sidecars are built from the `apps/api/src/bento` package.

Roborazzi screenshot goldens (`apps/android/**/screenshots/**/*.png`) are stored in Git LFS; run `git lfs install` before cloning. `make doctor` and `scripts/local-ci.sh` check for it.

## Backend Package

- `domain/`: pure entities, value objects, enums, domain errors.
- `ports/`: protocols/interfaces for repositories, blob stores, OCR, embeddings, thumbnails, jobs, encryption, manifest journal.
- `application/`: use cases and coordination services.
- `adapters/`: concrete adapters that implement ports.
- `infrastructure/`: DB sessions, migrations, config loading, logging, dependency wiring.
- `interfaces/http/`: FastAPI routers, request/response schemas, dependency overrides.
- `interfaces/worker/`: worker entrypoint, job dispatch loop, handler registration.
- `interfaces/cli/`: the `bento` CLI and its profile daemon.
- `interfaces/desktop/`: sidecar launcher and desktop-mode security middleware.
- `interfaces/android/`: engine entrypoints embedded by the Android app (Chaquopy).
- `interfaces/ocr_helper/`: OCR helper process.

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
- `Makefile`: `dev`, `up`, `down`, `logs`, `doctor`, `seed`, `test`, `lint` (check only), `format` (fix), plus desktop, smoke and release targets.
- `.env.example`: safe defaults with `STORAGE_BACKEND=local`.
- Root `README.md`: user setup, commands, architecture summary, limitations.
- `ruff.toml`, `biome.json`, root `package.json`: lint/format tooling (line width 120). `make lint` runs Ruff and Biome; `make format` applies fixes.
