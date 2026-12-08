# Merge Gates

The gate is GitHub Actions: every pull request runs `ci.yml`, and its `CI result` check must pass before a squash merge (see `dev/ci.md`). `scripts/local-ci.sh` reproduces those checks locally and adds what Actions does not run: Android benchmarks and the evidence a signed release needs (see `dev/local-ci.md`). The Android emulator journeys run in `android-journeys.yml` on pushes to `main`, not on pull requests.

## Per Change

- Tests for the touched area pass.
- `make lint` is clean (CI's Lint job).
- No forbidden layer imports.
- No duplicate shared helpers, clients, stores, DTOs, or primitives.
- The pull request notes mention the docs consulted and any assumptions.
- The `CI result` check passes (for Android changes that affect the emulator journeys, also `scripts/local-ci.sh --journeys`).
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
