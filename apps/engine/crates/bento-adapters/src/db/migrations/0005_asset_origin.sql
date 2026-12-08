-- `0004_telegram_first` -> `0005_asset_origin`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
ALTER TABLE assets ADD COLUMN origin VARCHAR(32);
UPDATE assets SET origin = 'device';
UPDATE assets SET origin = 'telegram_inbox' WHERE id IN (SELECT asset_id FROM inbox_items WHERE asset_id IS NOT NULL);
