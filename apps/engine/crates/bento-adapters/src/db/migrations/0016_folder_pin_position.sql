-- `0015_spaces` -> `0016_folder_pin_position`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
ALTER TABLE folders ADD COLUMN pin_position FLOAT;
CREATE INDEX ix_folders_pin_position ON folders (pin_position);
