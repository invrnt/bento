## What and why

<!-- What this changes and the problem it solves. Link the issue: "Closes #123". -->

## How it was tested

<!-- The CI checks run automatically on this pull request (docs/dev/ci.md).
     Describe the tests you added and any manual checks (platforms, devices, screenshots for UI changes).
     Optional: for Android changes the emulator journeys cover, paste the summary of
     scripts/local-ci.sh --android-fast --journeys (Actions has no emulator). -->

## Checklist

- [ ] Tests added or updated for the change.
- [ ] `make lint` is clean.
- [ ] CI checks are green (`CI result`).
- [ ] Docs and contracts (`docs/architecture`, `docs/api`) updated if behavior changed; `CHANGELOG.md` line under `## [Unreleased]` if user-visible.
- [ ] User-facing strings go through i18n, in Spanish and English.
- [ ] Nothing new leaves the device unencrypted, and no secret, code, session or key is logged.
- [ ] Every commit is signed off (`git commit -s`, see CONTRIBUTING.md); no version bump.
