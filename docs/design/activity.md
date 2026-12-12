# Activity (web)

"Actividad" replaced the "Jobs" screen: what Bento does in the background, grouped by purpose, in plain words.
Mock: [`mocks/activity.html`](mocks/activity.html). Code: `apps/web/src/features/activity`, the repair card in
`apps/web/src/features/settings/smart-search/RepairIndexCard.tsx`.

## Navigation

- The status pill in the top bar (and the sidebar footer) opens `/activity`. There is no sidebar entry.
- `/jobs` is retired: the app replaces it with `/activity` in history (`routeRedirects` in `routes/routeConfig.ts`).
- Desktop notifications keep opening `/activity?attention=<id>`, which focuses that notice.

## Data

- `GET /api/work/summary` drives the page and the pill (`api/work.ts`, `features/activity/workStore.ts`). One shared
  store: it refetches on `jobs` and `sync` changes from `GET /api/events` (`lib/changeStream.ts`) and polls as a
  fallback (3 s while work moves, 15 s otherwise, 10 s while the stream is open), never while hidden or unused.
- `GET /api/activity` still supplies cloud and account notices (recovery kit, devices, removed device, sync errors,
  clock) and the offline/removed states, which outrank the work headline.
- `GET /api/jobs` (cursor pages of 25) only loads while "Technical details" is open.

## Page

1. **Headline**: one sentence with the main task (`headline.group`) and the time left (`headline.eta_seconds`), a
   resource hint (CPU or internet) and the only pause control: "Pausar todo" / "Reanudar" (`POST /api/work/pause`,
   `/resume`). There is no per-group pause.
2. **En curso**: one row per group whose state is not `idle`, in the backend's order: title, `done` of `total` files,
   rate (per minute, or per hour below one a minute), ETA, the current item and a labelled progress bar. A paused
   group shows an "En pausa" badge and a grey bar.
   The uploads row adds the `/activity` upload stats: files and bytes ("114 de 678 archivos · 3 GB de 45 GB"), live
   speed and byte-based time left ("2,4 MB/s · quedan ~3 h"), a bar by bytes, the current file with its own bytes and
   bar, and a state badge (`features/activity/uploadModel.ts`): "Avanzando" (bytes moved in the last 10 s),
   "Preparando el siguiente", "Telegram pidió esperar" (`wait_seconds`, resumes on its own), "Sin espacio en disco"
   (a failure with `error_code` `disk_full`) or "Sin avance hace N min" (`seconds_since_progress` ≥ 3 min). When
   uploads lead the headline it says the same: the time left and speed, or why they stopped.
3. **Al día**: a pill per idle group (`up_to_date`).
4. **Necesitan atención · N**: failed files by name (never job ids), the group and a sentence mapped from
   `error_code` (`work.error.<code>`, else `work.error.fallback.<group>`), with "Reintentar" when `can_retry`
   (`POST /api/jobs/{job_id}/retry`). Cloud notices from `/activity` follow, minus `upload_failed` (now per file).
5. **Detalles técnicos (para soporte)**: collapsed by default (a labelled disclosure button). The raw job table with
   older/newer pages, and "Copiar diagnóstico", which copies JSON of the summary and the visible jobs with file names
   replaced by `[file]` and local paths by `[path]`.

Groups and their copy (`i18n/{es,en}/work.ts`): `smart_search` search by meaning, `uploads` uploads to your cloud,
`downloads`, `text_extraction` reading text in photos and PDFs, `thumbnails`, `sync`, `trash`.

## Top-bar status

From `headline.state`: `idle` → "Todo al día", `working` → "Trabajando…" (tooltip: main task and ETA), `paused` →
"Pausado", `attention` → "Necesita atención". A removed device or no connection (from `/activity`) outranks it; while
the work is idle, cloud notices and Telegram waits still show; without a summary it falls back to `/activity`.

## Repairing the index

There is no reindex button anywhere in the UI. Ajustes › Búsqueda inteligente ends with "Reparar el índice de
búsqueda", which only runs "Completar lo que falta" (`POST /api/admin/reindex {scope: "missing_only"}`, idempotent):

- It shows the files missing from the index and an estimate (`GET /api/admin/reindex/estimate?scope=missing_only`);
  the button is disabled when nothing is missing.
- While a repair runs (`summary.repair`) it shows its progress and "Cancelar reparación"
  (`POST /api/admin/reindex/{repair_id}/cancel`). A repair started from the CLI with `--all` shows the same way.
- A note says that redoing everything is only available from the CLI: `bento index repair --all`.
