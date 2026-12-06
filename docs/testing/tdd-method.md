# TDD Method

Use thin, focused TDD at each layer.

## Method

1. Write or update the smallest failing test for the behavior.
2. Implement through the intended layer boundary.
3. Refactor only within the area you are changing.
4. Run the tests for the touched area.
5. Note residual gaps in the pull request.

## Rules

- Tests must be deterministic and local.
- Prefer fakes/mocks for Telegram, OCR, embeddings, and ffmpeg in unit tests.
- Use temporary directories and temporary SQLite DBs for adapter tests.
- Do not require real Telegram credentials for automated tests.
- Do not require the real embedding model for automated tests.
