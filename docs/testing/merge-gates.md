# Merge Gates

GitHub Actions is not used. The gate is `scripts/local-ci.sh` plus `make lint` (Ruff and Biome), and changes land as squash-merged pull requests whose description carries the local-CI summary (see `dev/local-ci.md`).

## Per Change

- Tests for the touched area pass.
- `make lint` is clean.
- No forbidden layer imports.
- No duplicate shared helpers, clients, stores, DTOs, or primitives.
- The pull request notes mention the docs consulted and any assumptions.
- `scripts/local-ci.sh` passes and its summary is pasted in the pull request.
- API contracts and the frontend client stay aligned where both exist.
- Docker/dev commands remain usable.

## Release

- `make test` green.
- `make doctor` passes in local mode.
- Docker Compose local mode smoke passes.
- Critical journeys covered.
- README setup docs work from a clean clone.
- No required secret committed.
- No product behavior from the spec unassigned or untested.

## Desktop Release

- Renderer, preload, main-process, backend settings, and sidecar lifecycle tests pass.
- Fresh-install smoke passes on native Windows, macOS, and Linux.
- Packaged builds contain no development server URL, source `.env`, plaintext secret, or writable executable resource path.
- macOS artifact is signed/notarized; Windows artifact is signed for production; Linux artifact publishes checksum and dependency notes.
- Sidecar crash, restart, rollback, single-instance, upgrade, and uninstall-with-data-retained journeys pass.
- Docker/headless regression suite remains green.
