# Product: Settings, Recovery, Security

## Settings

Settings UI/API must show and, where safe, edit:

- Storage backend mode.
- Telegram configured/not configured.
- OCR enabled/disabled.
- Embeddings enabled/disabled.
- Model available/pending.
- Worker status.
- Data paths where useful.
- Effective source (`default`, `saved`, `environment`, or `policy`) and restart scope for each field.

## Settings Information Architecture

Sections (`apps/web/src/features/settings/sections.ts`): General, Cuenta y nube, Dispositivos, Respaldo, Búsqueda
inteligente, Avanzado, Acerca de. Contents per section: `product/telegram-first-experience.md` § Settings information
architecture. Environment variable names belong in Advanced/help text, not as primary labels.

## Editing UX

- Use typed controls, inline help, examples, units, and validation before submit.
- Mask secret fields permanently; reveal only newly typed text while focused and never redisplay stored plaintext.
- Show a sticky dirty-state action bar with `Descartar` and `Guardar cambios`.
- Before apply, summarize affected services and whether indexing/storage behavior changes.
- `Guardar y reiniciar` restarts only the required sidecars and shows step-by-step progress without closing the window.
- A failed apply rolls back automatically and offers safe diagnostics/copyable error codes.
- Telegram and model setup use guided tests before the related mode can be enabled.
- Native folder pickers select data/model locations; typed paths remain an Advanced option.
- Provide `Importar .env`, `Exportar configuración sin secretos`, and per-section restore defaults.
- First run: `product/telegram-first-experience.md` § First run. Every choice remains editable later.

Settings remain fully keyboard navigable, announce validation/status changes, preserve focus after saves, honor reduced motion, and use the Spanish i18n dictionary.

## Configuration Safety

- A central typed registry is the single source for defaults, aliases, constraints, sensitivity, and restart scope.
- `host`, desktop ephemeral ports, launch token, and packaged executable paths are desktop-managed and not ordinary editable fields.
- Data-directory changes require validation, an explicit migration/copy choice, sufficient-space check, and full app restart.
- Storage-backend changes require a readiness check and must not imply deletion or migration of existing blobs.
- Enabling OCR/embeddings explains CPU, disk, model, and reindex impact.
- Worker concurrency defaults to `1`; UI presets must keep a safe choice visually recommended.
- Concurrent edits use a settings revision and return a conflict instead of silently overwriting newer values.

## Doctor

`make doctor` must detect:

- Settings registry valid.
- Data directories present and writable.
- DB migrated.
- Docker Compose available.
- ffmpeg available.
- Git LFS installed.
- Model available or pending.
- Storage mode and Telegram configuration.
- Key store usable.

## Recovery And Manifest

Every important mutation writes a `manifest_events` record and can be exported as JSONL to `data/journal`.

Required event types:

- `asset_created`
- `asset_updated`
- `asset_deleted`
- `folder_created`
- `folder_moved`
- `blob_stored`
- `thumbnail_created`
- `ocr_indexed`
- `embedding_indexed`

Restoring a library on a new device uses Telegram sign-in plus pairing or the recovery kit
(`product/telegram-first-experience.md`).

## Security

- Local private app.
- Bind to localhost by default.
- No cloud AI.
- No secrets in logs.
- Upload validation and path traversal protections.
- Blobs stored in Telegram are always end-to-end encrypted (`architecture/telegram-first.md`); `NoOpEncryptionAdapter`
  covers local-only blobs.

## Ownership

Settings and recovery backend maintainer: SQLite data and storage/Telegram, by slice.
Frontend maintainer: jobs and settings UI.
Release validation maintainer: release hardening.
