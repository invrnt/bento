# Test Layers

## Backend Unit

- Domain entities and value objects.
- Use cases with fake ports.
- Query parsing and scoring rules.
- Job state transitions.

Target: fast, no DB, no network, no Docker. Rust `#[cfg(test)] mod tests` next to the code (`cargo test` in
`apps/engine`).

## Backend Integration

- rusqlite repositories with temporary SQLite.
- Catalog migration smoke: each legacy Alembic revision step up to head (`bento-adapters/src/db/migrations_tests.rs`).
- SQLite FTS5 behavior.
- sqlite-vec adapter and its exact-scan fallback.
- Local blob store with temp filesystem.
- Job queue claim/retry semantics.

## API

- axum route tests, in-process apps, temp data dir, fake Telegram cloud (`apps/engine/crates/bento-http/tests`).
- Upload success/duplicate/error paths.
- Drive/Photos/Search/Jobs endpoints.
- Error model shape.

## Worker

- Handler dispatch.
- Retry/backoff.
- Thumbnail/text extraction/OCR/embedding handlers with fake providers; job order (thumbnail → `text_extract` → OCR → embedding).
- Text extraction adapters on small generated files: encodings (UTF-8, BOM, Latin-1/Windows-1252), binary content, size caps, PDF text layers (hand-written PDFs from `pdf_with_pages` in `bento-adapters/src/text/pdf.rs`), malformed PDFs.

## Frontend

- Component tests for primitives and feature flows.
- API hook tests with mocked API.
- Accessibility checks for menus/dialogs/lightbox where feasible.

## E2E/Smoke

- Docker Compose smoke.
- `make doctor`.
- Upload, list in Drive, view Photos, search by filename, download.
- OCR/embedding smoke can use fakes or small fixtures.
