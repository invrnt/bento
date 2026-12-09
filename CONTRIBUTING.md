# Contributing to Bento

Thank you for helping. Bento is a local-first private cloud: your files stay on your devices and travel,
end-to-end encrypted, through your own Telegram account. Contributions of every size are welcome: bug
reports, translations, documentation, tests and code.

Please read the [Code of Conduct](CODE_OF_CONDUCT.md) first. Security problems are **not** reported in public
issues: follow [SECURITY.md](SECURITY.md).

## Before you start

- For a bug, open an issue with the bug form. For a feature or a larger change, open a feature request first
  and wait for agreement on the approach: it saves you from a pull request that cannot be merged.
- Skim the [architecture overview](docs/dev/architecture.md) and the [docs index](docs/README.md). Contracts live in
  [`docs/architecture`](docs/architecture) and [`docs/api`](docs/api); [`AGENTS.md`](AGENTS.md) is the short rule
  list (also used by AI agents).
- Install [Git LFS](https://git-lfs.com) and run `git lfs install` **before cloning**: the Android screenshot
  goldens are stored in LFS.

## What you need for the part you want to touch

You do not need every toolchain. Install only what your change needs.

| Part                                     | You need                                                                                      | Guide                                                                                  |
| ---------------------------------------- | --------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| Web UI (`apps/web`)                      | Node 22+ and npm                                                                              | [developer docs](docs/dev/README.md)                                                   |
| Engine: API, worker, CLI (`apps/engine`) | Rust stable via [rustup](https://rustup.rs), pkg-config and libheif >= 1.17 (ffmpeg optional) | [developer docs](docs/dev/README.md), [CLI](docs/dev/cli.md)                           |
| Desktop app (`apps/desktop`)             | Node 24 (22.17 to 25 works for development) plus the web and engine requirements              | [first run](docs/desktop/install-first-run.md), [releasing](docs/desktop/releasing.md) |
| Android app (`apps/android`)             | JDK 17, Android SDK and NDK, Git LFS, Rust with the Android targets and cargo-ndk             | [docs/dev/android.md](docs/dev/android.md)                                             |
| Repo tooling (`scripts`)                 | [Bun](https://bun.sh) (release tool, README generator, setup, seed, doctor)                   | [releasing](docs/dev/releasing.md)                                                     |
| Pairing relay (`apps/relay`)             | Node 22+ and Wrangler                                                                         | [docs/dev/relay.md](docs/dev/relay.md)                                                 |
| Public site (`apps/site`)                | Node 22+                                                                                      | [docs/dev/site.md](docs/dev/site.md)                                                   |
| Documentation (`docs`)                   | Nothing                                                                                       | [docs/README.md](docs/README.md)                                                       |

More guides: [several devices on one machine](docs/dev/multi-device.md) and
[Telegram API credentials](docs/dev/telegram-credentials.md); all are indexed in [docs/dev](docs/dev/README.md).
The fake Telegram cloud lets you develop and test without a real account; never use someone else's account or real
data in tests.

## Architecture rules

- Clean architecture in the engine crates: `interfaces -> application -> domain`, `adapters -> ports`,
  `infrastructure -> adapters`.
- External systems only behind ports and adapters; no business rules in HTTP handlers or React components.
- Everything that leaves the device (Telegram, the relay) is end-to-end encrypted. Never log secrets, Telegram
  sessions, login or pairing codes, recovery kits or keys.
- No new framework, state library, ORM, queue, vector DB or design system without updating
  [`docs/architecture`](docs/architecture) first; change a contract and its docs in the same pull request.
- Use `https://bentocloud.app` for public URLs; tests use `bento.example`.

Details: [docs/dev/architecture.md](docs/dev/architecture.md) and [docs/architecture](docs/architecture).

## Code style

Rust is formatted with rustfmt (`apps/engine/rustfmt.toml`) and linted with clippy (`make clippy`; not a CI gate
until the existing warnings are fixed); TypeScript, JavaScript and CSS with Biome (`biome.json`); line width is 120
(Kotlin too: ktlint and detekt). The engine's layer rules are enforced by the crate graph (`apps/engine/crates/*`: a
crate cannot import one it does not depend on).
`.editorconfig` gives editors the same defaults.

```sh
make lint                  # check only
make format                # fix
make pre-commit-install    # run both automatically on commit (needs https://pre-commit.com installed)
```

Large mechanical commits (repository-wide formatting) are listed in `.git-blame-ignore-revs`. Run this once so
`git blame` skips them:

```sh
git config blame.ignoreRevsFile .git-blame-ignore-revs
```

## Tests and CI

Write tests in the same change as the code. Domain and application tests must not need SQLite, Telegram, OCR,
embeddings, ffmpeg or Docker.

Push your branch and open the pull request: GitHub Actions runs the checks automatically (lint, the Rust engine
when it changes, web, desktop, relay, site and docs, Bun tooling, Android when it is affected, and the DCO sign-off).
The pull request can be merged only when the aggregate `CI result` check is green. If this is your first contribution,
a maintainer has to approve the workflow run before it starts; that is a GitHub safeguard for new contributors,
not a judgment of your change. What each job does: [continuous integration](docs/dev/ci.md).

To reproduce the checks on your machine before pushing, use [`scripts/local-ci.sh`](scripts/local-ci.sh)
([how it works](docs/dev/local-ci.md)):

```sh
scripts/local-ci.sh --light                    # engine (if changed), web, desktop, site, relay, tooling
scripts/local-ci.sh --auto main                # only the components your branch touches
scripts/local-ci.sh --merge                    # light + fast Android checks (JDK 17, Android SDK)
```

You do not need to paste its summary into the pull request. It is still useful for Android changes that CI cannot
cover: the emulator journeys (`--journeys`) run only locally, and maintainers run them before merging such changes.

## Internationalization

User-facing text goes through the i18n dictionaries. Spanish is the default locale; add the English string in the
same change. Update user and developer docs when behavior changes.

## Commits and pull requests

- Branch from `main` as `feature/<topic>` or `fix/<topic>`; keep pull requests small and focused (one concern each).
- Commit messages: a short imperative subject (up to 72 characters) that names the area, for example
  `Android: keep the viewer position after rotation`, and a body explaining why when it is not obvious.
- Every commit carries a **Developer Certificate of Origin** sign-off (see below).
- Add a line to [`CHANGELOG.md`](CHANGELOG.md) under `## [Unreleased]` for any user-visible change.
- Pull requests are squash-merged into `main` with linear history once the CI checks are green and a maintainer
  has approved. Exception: a PR whose commits are meaningful on their own, such as a mechanical formatting commit
  that must stay separate for `.git-blame-ignore-revs`, is fast-forwarded (rebased) by a maintainer instead.
- Do not bump the version or touch `VERSION`; releases are cut by maintainers ([releasing](docs/dev/releasing.md)).

## License and sign-off

Bento is licensed under the [GNU Affero General Public License v3.0 only](LICENSE) (`AGPL-3.0-only`). By
contributing you agree that your contribution is licensed under the same license ("inbound = outbound"); there is
no separate contributor license agreement and you keep the copyright of your work.

Instead of a CLA we use the [Developer Certificate of Origin 1.1](https://developercertificate.org/): by adding a
`Signed-off-by` line you certify that you wrote the change or otherwise have the right to submit it under the
project's license. Sign off every commit with `git commit -s`, which adds:

```text
Signed-off-by: Your Name <you@example.com>
```

Use your real name or the name you are publicly known by, and an email you can be reached at. To sign off a
branch after the fact: `git rebase --signoff main`. Do not submit code you cannot license under AGPL-3.0 (for
example code copied from projects with incompatible licenses); third-party code needs its license recorded in
[third-party notices](docs/legal/en/third-party-notices.md).

## AI-assisted contributions

Agents and AI tools are welcome; they follow [`AGENTS.md`](AGENTS.md) like everyone else. You remain responsible
for every line you submit: review it, test it and sign it off yourself.
