# Launch checklist (owner actions)

What is still pending and needs the owner's accounts, certificates, devices or decisions. One-time setup that is
already done is documented where it is used: [releasing](releasing.md#one-time-setup-owner) (release key, release
environment, tools), [Telegram API credentials](telegram-credentials.md), [pairing relay](relay.md),
[public site](site.md), [update-manifest key](../desktop/releasing.md), [Android keystore](android-release.md) and
the [required CI check](ci.md#the-required-check).

## Pending

1. **Windows and macOS code signing** ([#67](https://github.com/invrnt/bento/issues/67)). Bento has applied to the
   SignPath Foundation program for Windows ([code signing policy](../../CODE_SIGNING.md)); macOS has no certificate.
   Until then `release-build.yml` builds both unsigned ([releasing](releasing.md#building-on-windows-and-macos)).
2. **Windows and macOS machines with the certificates**, for the local signed-build route
   ([releasing](releasing.md#building-on-windows-and-macos)).
3. **Counsel review.** The reading of the Telegram API terms applied in the product: data obtained from Telegram
   (Inbox, imports) is never sent to OCR/embeddings (§1.5); Bento discloses that it uses the Telegram API and is not
   affiliated with Telegram (§2.2–2.3); automatic Inbox reactions are documented to users (§1.4). Also the
   smart-search model's Gemma Prohibited Use Policy line and whether Bento's terms should link it (decision D2 in
   [smart search](../design/smart-search.md#decisions-maintainer-2026-11-2627)).
4. **Manual checks not run yet:** the real-model smart-search pass on macOS and Windows
   ([smart search](smart-search.md)); the photo-backup emulator journeys and the physical-device check
   ([photo backup](../design/photo-backup.md), [Android performance](android-performance.md)).

## Recommended

- An external security audit of the crypto and pairing protocols before 1.0 (see the residual risks in
  [`docs/design/telegram-first.md`](../design/telegram-first.md)).
- Publish installers also under version-free names so the site can link straight to the latest files.

## Deferred features (specified, not built)

An iPhone app, files on demand in the OS file manager and public links for non-Telegram recipients
([`docs/product/telegram-first-experience.md`](../product/telegram-first-experience.md) § Deferred), and
search by meaning on the phone ([smart search, Android decision](../design/smart-search.md#android-decision)).
Shared spaces (the family cloud) have their program in `docs/design/shared-spaces.md`.
