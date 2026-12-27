# Usage statistics contract

Pseudonymous, content-free usage statistics. The user-facing field list is
[docs/user/en/telemetry.md](../user/en/telemetry.md) (Spanish: `docs/user/es/telemetria.md`); this page is the
contract between the engine, its clients and the receiver.

## Local API (engine)

| Method | Path | Body | Response |
|---|---|---|---|
| GET | `/api/telemetry` | | `TelemetryResponse` |
| PUT | `/api/telemetry` | `{level: "off" \| "minimal"}` | `TelemetryResponse`; `400 telemetry_locked` when the level is fixed |
| POST | `/api/telemetry/reset` | | `TelemetryResponse` (new pseudonym on the next batch) |
| POST | `/api/telemetry/forget` | | `TelemetryResponse` (asks the receiver to delete up to 3 recent pseudonyms, then starts over) |

`TelemetryResponse` is `{level, source, locked, install, sent: [{sent_at, batch}], pending: [TelemetryBatch]}`.
`source` is `default`, `saved`, `do_not_track`, `environment` or `automation`; `locked` is true for the last three
and for builds that never send.

Precedence: `DO_NOT_TRACK` (truthy) > `BENTO_TELEMETRY=off|minimal` > CI variables (`CI`, `GITHUB_ACTIONS`, …) >
debug build or fake cloud > the saved choice > `default_level(region)`, which returns `minimal` everywhere today. It
takes an optional region so a per-region default can be added later without touching callers.

Clients: web `Ajustes › General` (`features/settings/TelemetryCard.tsx`), Android `Ajustes › Acerca de`
(`feature/settings` `AboutSettingsPage.kt`), CLI `bento telemetry status|on|off|reset|delete`.

## Counting

`bento-http` `routes_telemetry::telemetry_layer` counts a feature when a mapped route (`feature_for`) answers 2xx,
and marks the day as used by a person on any counted feature or non-`GET` request. Space limit errors carry a
`SpaceLimitSignal` extension that becomes `space.limit_reached`. Counts live in `<data_dir>/telemetry.json` with the
pseudonym, the pending batches and the last 30 days of sent batches; nothing is counted while the level is `off`.

The worker ticks 60 s after start and then every 10 minutes: it closes finished days into a batch, takes the weekly
snapshot (also right after an update), and delivers due batches (3 attempts, 8 h apart, dropped after 7 days).

## Receiver

`https://bentocloud.app/api/telemetry/v1` (override with `BENTO_TELEMETRY_ENDPOINT`):

- `POST /events`: one `TelemetryBatch` as JSON, at most 8 KB. `202` stored or dropped by the daily cap, `400` shape
  not allowed, `413` too large, `415` not JSON, `503` not set up or storage failed (the engine retries).
- `DELETE /installs/{hash}`: `204` after deleting every batch of that pseudonym, `400` for a malformed hash.

The receiver (`apps/site/server/telemetry.js`) accepts only the closed shape of `SCHEMA_VERSION` 1. Any new event,
field or value needs the engine, the receiver, both user guides and the privacy policy to change together.
