# Roadmap

Where Bento is heading, as far as the maintainers can see today. Every item links to the document that describes
it. What has shipped is in the [changelog](CHANGELOG.md).

This is a direction, not a promise: priorities change with what people report, what we learn and how much time a
small team has. There are no dates on purpose.

## Now: 0.1.x, stabilizing the first release

- Fix what people report in 0.1.x across desktop, Android, the CLI and sync ([changelog](CHANGELOG.md),
  [how to report](SUPPORT.md)).
- Signed Windows and macOS installers: the code-signing certificates are pending
  ([#67](https://github.com/invrnt/bento/issues/67), [code signing policy](CODE_SIGNING.md)), so desktop builds for
  Windows and macOS are unsigned and the system warns before the first launch
  ([desktop releasing](docs/desktop/releasing.md), [releasing](docs/dev/releasing.md)).
- Signed and notarized macOS builds of the `bento` CLI; today a browser download may be blocked by Gatekeeper
  ([CLI packaging](docs/dev/cli.md)).
- Watch on real Telegram servers, with large libraries and long-running devices, what the simulated cloud cannot
  prove: flood limits, file-reference refresh and Telegram's restrictions on approving a new sign-in
  ([residual risks](docs/design/telegram-first.md)).
- Android on physical phones: performance budgets and overnight and battery behaviour of photo backup; also a first
  run of the photo backup emulator journeys ([photo backup](docs/design/photo-backup.md),
  [Android performance](docs/dev/android-performance.md),
  [Android known limitations](docs/design/android.md#known-limitations)).

## Next

- Shared spaces: a family cloud that several people, each with their own Telegram account, see and add to, next to
  each person's private space ([design and plan](docs/design/shared-spaces.md),
  [what it will look like](docs/product/shared-spaces.md)).
- Search photos by what they show: an opt-in addition to search by meaning, run on the computer from photo previews
  ([smart search, deferred tracks](docs/design/smart-search.md#deferred-tracks)).
- Search by meaning on Android, embedding only the query on the phone; behind a spike with go/no-go criteria
  ([smart search, Android decision](docs/design/smart-search.md#android-decision)).
- Google Play as a second Android channel, with the same package name and signing key so people can move over
  ([Android product spec](docs/product/android.md)).
- Newer Python and `cryptography` builds inside the Android app ([#98](https://github.com/invrnt/bento/issues/98),
  [Android known limitations](docs/design/android.md#known-limitations),
  [Android runtime](docs/architecture/android-runtime.md)).
- An external security audit of the encryption and pairing protocols before 1.0
  ([launch checklist](docs/dev/launch-checklist.md#recommended)).

## Later

These are specified but need their own program of work.

- An iPhone app ([deferred features](docs/product/telegram-first-experience.md#deferred-specified-not-built)).
- Files on demand in the system file manager: Windows Cloud Files, macOS File Provider, Linux FUSE, and an Android
  documents provider ([deferred features](docs/product/telegram-first-experience.md#deferred-specified-not-built),
  [Android out of scope for v1](docs/product/android.md#14-out-of-scope-for-v1-specified-so-nobody-builds-them-by-accident)).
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
- Face recognition and grouping by people ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- Automatic captions for photos ([smart search](docs/design/smart-search.md),
  [embedding models research](docs/research/embedding-models-2026.md)).
- Photo editing beyond rotating and fixing the date and time
  ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- Place names, reverse geocoding and a map view ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- Deleting originals from the phone automatically, and two-way sync of deletions
  ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- RAW formats other than DNG, and iOS Live Photo pairing
  ([photo backup non-goals](docs/design/photo-backup.md#non-goals)).
- A hosted web app that works without Bento running on one of your devices
  ([CLI out of scope](docs/product/cli.md#out-of-scope)).
- Features that need a GPU: Bento is CPU-first ([principles](docs/README.md#principles)).
- For the Android v1: widgets beyond the Quick Settings tile, Wear OS and Android Auto
  ([Android out of scope for v1](docs/product/android.md#14-out-of-scope-for-v1-specified-so-nobody-builds-them-by-accident)).

## Propose something

Start a thread in [Discussions › Ideas](https://github.com/invrnt/bento/discussions/categories/ideas): describe the
problem before the solution, and say what it would change for privacy. Ideas that get agreement become issues and may
land on this page. Questions go to [Q&A](https://github.com/invrnt/bento/discussions/categories/q-a); see
[SUPPORT.md](SUPPORT.md).
