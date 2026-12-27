# Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

> **Status:** Bento has applied to the SignPath Foundation program and is waiting for approval. Until then, Windows
> releases are not code-signed (see [#67](https://github.com/invrnt/bento/issues/67)), and this policy describes how
> they will be signed. The release notes say which releases are signed.

## What is signed

- **Windows (Authenticode, through SignPath Foundation):** the Windows x64 desktop installer and the Windows executables
  that each GitHub release publishes (the `bento` CLI and the downloadable add-ons). The certificate is issued to
  SignPath Foundation, so Windows shows "SignPath Foundation" as the publisher.
- **Every platform:** each release's `SHA256SUMS` files, the desktop update manifests and the release tags are signed with
  Bento's own release keys ([verify your download](docs/user/en/verify-downloads.md)). Android APKs are signed with
  Bento's Android key.
- **macOS:** not code-signed or notarized yet.

Only binaries built from this repository's source are signed. Bento does not use SignPath to sign third-party
binaries that it bundles unchanged.

## How a release is signed

1. A maintainer tags the release on `main` with a signed tag.
2. `.github/workflows/release-build.yml` builds the Windows packages from that tag on GitHub-hosted runners, with the
   steps documented in [docs/dev/releasing.md](docs/dev/releasing.md). No signing key is stored in GitHub Actions.
3. The workflow submits the unsigned files to SignPath, which verifies that they come from that workflow run.
4. An approver reviews and approves each signing request by hand in SignPath. Nothing is signed without that approval.

## Team roles

Bento is maintained by a single maintainer for now. The roles grow with the team; changes are made in this file.

| Role | Members | Responsibility |
| --- | --- | --- |
| Committers | [@invrnt](https://github.com/invrnt) | May change the source without further review. |
| Reviewers | [@invrnt](https://github.com/invrnt) | Review every pull request from people who are not committers before it merges. |
| Approvers | [@invrnt](https://github.com/invrnt) | Approve each signing request. |

All members use multi-factor authentication on GitHub and on SignPath. Changes to `main` go through pull requests with
the required checks (see [CONTRIBUTING.md](CONTRIBUTING.md)).

## Privacy

Bento's [privacy policy](https://bentocloud.app/en/privacy/) lists every networked system the program contacts and
what each one receives. In short: Bento stores your files in your own Telegram account, which you connect yourself,
and encrypts everything on your device before uploading it. Pairing a new device goes through a relay that only passes
encrypted messages. The desktop app checks GitHub for updates, and optional features such as search by meaning download
their models only when you turn them on. No Bento server holds your files and there are no ads; Bento sends pseudonymous usage statistics with no content,
which you can turn off ([what is sent](docs/user/en/telemetry.md)). More detail, including
what Telegram can see: [privacy and security](docs/user/en/privacy-and-security.md).

## Reporting

Report a signed binary that you believe was not built from this repository, or any other security issue, through
[private vulnerability reporting](https://github.com/invrnt/bento/security/advisories/new). See [SECURITY.md](SECURITY.md).
