# Roadmap

Where Bento is heading, as far as the maintainers can see today. What has shipped is in the
[changelog](CHANGELOG.md); the work itself is tracked in [issues](https://github.com/invrnt/bento/issues).

This is a direction, not a promise: priorities change with what people report, what we learn and how much time a
small team has. There are no dates on purpose.

## Now

- Fix what people report in 0.4.x across desktop, Android, the CLI and sync ([how to report](SUPPORT.md)).
- Signed Windows and macOS packages. Windows signing waits on the SignPath Foundation program and macOS has no
  certificate yet, so both are unsigned and the system warns before the first launch
  ([#67](https://github.com/invrnt/bento/issues/67), [code signing policy](CODE_SIGNING.md)).
- Recovery kit and key hardening: rotate vault keys when a new recovery kit is created
  ([#153](https://github.com/invrnt/bento/issues/153)), confirm the kit by asking for more than its last group
  ([#154](https://github.com/invrnt/bento/issues/154)) and protect the Telegram session on machines without a system
  keychain ([#155](https://github.com/invrnt/bento/issues/155)).
- Move the desktop build to Electron Forge 8 ([#96](https://github.com/invrnt/bento/issues/96)).
- Android on physical phones: performance budgets and the overnight and battery behaviour of photo backup
  ([Android performance](docs/dev/android-performance.md#open-items)).

## Next

- More ways to install: Flatpak and AppImage for Linux ([#69](https://github.com/invrnt/bento/issues/69)), F-Droid
  ([#68](https://github.com/invrnt/bento/issues/68)) and Google Play for Android, and Android phones without Google
  Play Services ([#156](https://github.com/invrnt/bento/issues/156)).
- Shared spaces: a family cloud that several people, each with their own Telegram account, see and add to, next to
  each person's private space ([design and plan](docs/design/shared-spaces.md),
  [what it will look like](docs/product/shared-spaces.md)).
- Search by meaning on Android, embedding only the query on the phone
  ([smart search, Android decision](docs/design/smart-search.md#android-decision)).
- An external security audit of the encryption and pairing protocols before 1.0
  ([launch checklist](docs/dev/launch-checklist.md#recommended)).

## Later

These are specified but need their own program of work.

- An iPhone app ([deferred features](docs/product/telegram-first-experience.md#deferred-specified-not-built)).
- Files on demand in the system file manager: Windows Cloud Files, macOS File Provider, Linux FUSE, and an Android
  documents provider ([deferred features](docs/product/telegram-first-experience.md#deferred-specified-not-built)).
- Public links for people who do not use Telegram, through a proxy that never sees keys
  ([deferred features](docs/product/telegram-first-experience.md#deferred-specified-not-built)).
- Video scrubbing thumbnails ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- Compacting thumbnail packs after many deletions ([thumbnails](docs/architecture/thumbnails.md)).

## Not planned

The docs rule these out on purpose. A proposal that changes one of them needs a strong case and a change to the
design documents first.

- Cloud AI services: text recognition and search run only on your devices
  ([performance and security](docs/architecture/performance-security.md)).
- Analytics or ads ([privacy and security](docs/user/en/privacy-and-security.md), [FAQ](docs/user/en/faq.md)).
- Using what comes from Telegram (inbox, imported chats) for text recognition or search by meaning, as the Telegram
  API terms require ([Telegram-first design](docs/design/telegram-first.md)).
- Face recognition, automatic captions, place names and a map view
  ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- Photo editing beyond rotating and fixing the date and time
  ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- Deleting originals from the phone automatically, and two-way sync of deletions
  ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- A hosted web app that works without Bento running on one of your devices
  ([CLI out of scope](docs/product/cli.md#out-of-scope)).
- Features that need a GPU: Bento is CPU-first ([principles](docs/README.md#principles)).

## Propose something

Start a thread in [Discussions › Ideas](https://github.com/invrnt/bento/discussions/categories/ideas): describe the
problem before the solution, and say what it would change for privacy. Ideas that get agreement become issues and may
land on this page. Questions go to [Q&A](https://github.com/invrnt/bento/discussions/categories/q-a); see
[SUPPORT.md](SUPPORT.md).
