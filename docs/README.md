# Bento documentation

Bento is an open source (AGPL), local-first private cloud that stores your files, encrypted, in your own Telegram account. This folder is the documentation map: guides for people who use Bento, a contributor guide, and the design and architecture reference.

The contracts in [`architecture/`](architecture/) and [`api/`](api/) are authoritative. They are maintained alongside the code: a change that alters behavior, an endpoint, an event or a data shape must update the matching contract in the same change.

## Using Bento

- [`user/es/`](user/es/README.md): user guides in Spanish (the default language).
- [`user/en/`](user/en/README.md): user guides in English.
- [`desktop/`](desktop/): desktop app installation and operation.
  - [`install-first-run.md`](desktop/install-first-run.md): installing and first launch.
  - [`settings-recovery.md`](desktop/settings-recovery.md): settings, recovery and device management.
  - [`settings-recovery.en.md`](desktop/settings-recovery.en.md): settings, recovery and device management (English).
  - [`releasing.md`](desktop/releasing.md): desktop packaging, signing and updates.
- [`legal/`](legal/README.md): privacy policy, terms and third-party notices (`es/` and `en/`).
- [`../SUPPORT.md`](../SUPPORT.md): where to ask for help and how to report a problem.
- [`../ROADMAP.md`](../ROADMAP.md): where Bento is heading.
- [`telegram-setup.md`](telegram-setup.md): why there is nothing to configure by hand in Telegram.

## Contributing

- [`../CONTRIBUTING.md`](../CONTRIBUTING.md): how to propose and submit changes.
- [`dev/good-first-issues.md`](dev/good-first-issues.md): small, well-scoped tasks to start with.
- [`dev/README.md`](dev/README.md): developer guide index, build-time configuration, code style (Ruff and Biome) and Git LFS.
- [`dev/ci.md`](dev/ci.md): continuous integration on GitHub Actions: workflows, the required check and security.
- [`dev/local-ci.md`](dev/local-ci.md): `scripts/local-ci.sh`, which reproduces CI locally and runs the emulator
  journeys and release evidence.
- [`dev/releasing.md`](dev/releasing.md): versions, signing and publishing with the local release tool (see also [`dev/android-release.md`](dev/android-release.md)).
- [`dev/architecture.md`](dev/architecture.md): processes, packages and data flow at a glance.

## Design and architecture

- [`architecture/`](architecture/): system overview, repo structure, boundaries and layers, Telegram-first vault and sync, thumbnails and encrypted thumbnail packs ([`thumbnails.md`](architecture/thumbnails.md)), API integration, routing, state, styling, i18n and accessibility, performance and security, and the desktop, Android and CLI runtimes.
- [`api/`](api/): HTTP and wire contracts: endpoint map, error model, jobs and events, uploads, search and smart search, pairing relay, photo backup, peer indexing, and the Android, CLI and Telegram-first endpoints.
- [`product/`](product/): behavior specs for each product area: drive, photos, upload, search, indexing and media, jobs, storage and Telegram, settings, recovery and security, Android and CLI.
- [`design-system/`](design-system/): the brand book, tokens, primitives, motion and interaction rules, and the Android design system.
- [`design/`](design/): feature design documents, with their decisions and trade-offs:
  - [`smart-search.md`](design/smart-search.md): on-device OCR and semantic search.
  - [`photo-backup.md`](design/photo-backup.md): automatic photo and video backup.
  - [`telegram-first.md`](design/telegram-first.md): Telegram as the encrypted store and replication log.
  - [`shared-spaces.md`](design/shared-spaces.md): shared spaces (the family cloud): design, decisions and program plan. Planned, not built; contracts in [`architecture/shared-spaces.md`](architecture/shared-spaces.md) and [`api/shared-spaces-contract.md`](api/shared-spaces-contract.md), screens in [`product/shared-spaces.md`](product/shared-spaces.md).
  - [`android.md`](design/android.md): the Android app and its embedded backend.
  - [`cli.md`](design/cli.md): the `bento` command line client and daemon.
  - [`context-menus.md`](design/context-menus.md): right-click menus in the web UI.
  - [`activity.md`](design/activity.md): the Activity screen (background work by purpose) and the search index repair.
  - [`readme.md`](design/readme.md): the generated README, its scenes and GitHub constraints.
- [`testing/`](testing/): test layers, TDD method, merge gates, and the critical and Android journeys.
- [`research/`](research/): source-cited technology research ([`embedding-models-2026.md`](research/embedding-models-2026.md)) and dated measurement reports in [`research/measurements/`](research/measurements/).
- [`security/`](security/): the [threat model](security/threat-model.md) and security audit reports ([`android-security-review-2026-11.md`](security/android-security-review-2026-11.md)).

## Principles

- Local-first and CPU-first; each device's SQLite database is its local source of truth.
- Telegram-first: your own Telegram account (MTProto) is the encrypted blob store and the replication log between devices.
- Everything that leaves the device is end-to-end encrypted; Telegram and the pairing relay only see ciphertext.
- The app still works with `STORAGE_BACKEND=local` (single device, no Telegram).
