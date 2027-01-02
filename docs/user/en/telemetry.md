# Usage statistics

Español: [Estadísticas de uso](../es/telemetria.md).

Bento sends a small daily summary of how it is used: how many times each feature was used and, once a week, rough ranges of the library and shared space sizes. We use it to decide what to improve, for example whether shared spaces need more room than their current people limit. This page lists everything that is sent, field by field.

## In short

- It is on at the **Minimal** level. You turn it off with one switch, and it stops sending right away.
- It carries a **random pseudonym** for the installation, never your account, phone number, or device. It is not anonymous: the pseudonym links the summaries of one installation. That is why you can change it and delete what was sent.
- It **never** includes files or their content, names of files, folders, albums, or spaces, search text, paths, your phone number, your Telegram account, or anything about the people you share with.
- The server does not store your IP address and deletes each summary after 25 months.
- All the code is public: the sender is in `apps/engine/crates/bento-domain/src/telemetry.rs` and the receiver in `apps/site/server/telemetry.js`.

## How to turn it off

- **Desktop:** Settings › General › Usage statistics › Send usage statistics.
- **Android:** Settings › About › Usage statistics.
- **Terminal:** `bento telemetry off` (and `bento telemetry on` to turn it back on). `bento telemetry status` shows the level and the last batch.
- **Environment variables:** `DO_NOT_TRACK=1` always turns it off, whatever the settings say. `BENTO_TELEMETRY=off` or `BENTO_TELEMETRY=minimal` fixes the level on that machine.
- **Continuous integration:** when a variable such as `CI`, `GITHUB_ACTIONS`, or `GITLAB_CI` is set, nothing is sent unless `BENTO_TELEMETRY=minimal` asks for it.
- Development builds (unoptimized, or using the test cloud) never send.

When you turn it off, Bento discards what it had counted or pending and no longer connects to `bentocloud.app` for this.

## See what is sent

On desktop, **See what is sent** opens the batches of the last 30 days and the pending ones, exactly as they leave the device. In the terminal, `bento telemetry status --json` shows the same.

A typical batch looks like this:

```json
{
  "schema": 1,
  "install": "3f0c…64 characters…9a1e",
  "day": "2027-01-10",
  "app_version": "0.8.0",
  "channel": "stable",
  "platform": "windows",
  "runtime": "desktop",
  "os_major": "10",
  "arch": "x64",
  "events": [
    { "name": "app.active", "background_only": false },
    { "name": "usage.daily", "counts": { "files_uploaded": 12, "search_queries": 3 } }
  ]
}
```

## Delete what was sent

- **New pseudonym:** the next batches use a new pseudonym, unrelated to the previous one.
- **Delete my sent data** (or `bento telemetry delete`): asks the server to delete everything tied to your recent pseudonyms (up to three) and starts with a new one.

If you uninstall Bento, the pseudonym goes away with its data folder, and nothing sent can be tied back to you. Whatever remains is deleted after 25 months.

## What is sent

Every batch carries these shared fields:

| Field | What it is |
|---|---|
| `schema` | Format version (`1` today). |
| `install` | The pseudonym: the SHA-256 hash of a random identifier stored in `telemetry.json`, in Bento's data folder. It renews itself every 13 months. |
| `day` | The day (no time) the summary covers. |
| `app_version`, `channel` | The Bento version and whether it is `stable` or `beta`. |
| `platform`, `runtime` | `windows`, `macos`, `linux`, `android` or `ios`, and whether it is the desktop app (`desktop`), a server without a screen or the CLI (`headless`), or the phone (`android` or `ios`). |
| `os_major`, `arch` | Only the major OS version (for example `14`) and the architecture (`x64`, `arm64`). |

And a list of events:

| Event | When | Fields |
|---|---|---|
| `app.active` | Every day Bento ran. | `background_only`: whether it only worked in the background, with no screen or command opened. |
| `usage.daily` | Every day with use. | `counts`: how many times each feature was used (only the ones used, at most 999 each). The list is below. |
| `space.limit_reached` | When a shared space turns someone away because of its limit. | `limit`: `members` (people) or `open_invites` (open invitations), and `count`: the limit that was reached. |
| `settings.weekly` | Once a week. | Whether automatic backup, text recognition, and smart search are on, and how many devices you have (`0` to `9`, or `10+`). |
| `library.weekly` | Once a week. | Ranges of the number of items (`0`, `1-99`, `100-999`, `1k-10k`, `10k-100k`, `100k+`) and of the size (`<1GB`, `1-10GB`, `10-100GB`, `100GB-1TB`, `1TB+`), overall and for photos and videos only. |
| `spaces.weekly` | Once a week. | How many shared spaces you created and joined, how many people are in each (just the number, sorted), and the most open invitations in any one of them. |
| `onboarding.step` | Once per step. | `step`: connecting the library, first upload, second device, first space created, or first space joined, and `install_age`: how long it took, in ranges (`0d`, `1-6d`, `7-29d`, `30-89d`, `90d+`). |
| `update.result` | The day a new version first starts. | The previous version, the new one, and the result. |

The features `usage.daily` counts: `files_uploaded`, `files_downloaded`, `files_opened`, `folders_created`, `search_queries`, `albums_created`, `favorites_changed`, `photo_edits`, `items_trashed`, `items_restored`, `telegram_shares`, `inbox_imports`, `takeout_imports`, `folder_imports`, `backup_sources_added`, `device_pairings`, `spaces_created`, `space_invites_created`, `space_joins`, and `space_items_moved`. It counts the action, never what it was done to.

## How it travels and is stored

- Bento sends one summary a day plus a weekly one (also on the day it updates) to `https://bentocloud.app/api/telemetry/v1/events`, over HTTPS and without cookies. If that fails, it retries a few times over a week and then discards it.
- The server rejects any field not on this page, keys the pseudonym again with a secret before storing it, and stores no IP address or other connection data.
- Summaries are kept for 25 months in a Cloudflare database. We will only publish aggregate figures.

More legal detail in the [privacy policy](https://bentocloud.app/en/privacy/#telemetry).
