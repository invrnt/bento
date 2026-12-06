## What and why

<!-- What this changes and the problem it solves. Link the issue: "Closes #123". -->

## How it was tested

<!-- Paste the summary printed by scripts/local-ci.sh (GitHub Actions does not run here):
     scripts/local-ci.sh --auto main     or     scripts/local-ci.sh --light
     Add manual checks (platforms, devices, screenshots for UI changes). -->

## Checklist

- [ ] Tests added or updated for the change.
- [ ] `make lint` is clean.
- [ ] Local CI summary pasted above (`scripts/local-ci.sh`) and green for the components touched.
- [ ] Docs and contracts (`docs/architecture`, `docs/api`) updated if behavior changed; `CHANGELOG.md` line under `## [Unreleased]` if user-visible.
- [ ] User-facing strings go through i18n, in Spanish and English.
- [ ] Nothing new leaves the device unencrypted, and no secret, code, session or key is logged.
- [ ] Every commit is signed off (`git commit -s`, see CONTRIBUTING.md); no version bump.
