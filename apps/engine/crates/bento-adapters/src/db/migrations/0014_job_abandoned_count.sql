-- `0013_thumbnail_packs` -> `0014_job_abandoned_count`: the SQL `alembic upgrade` runs on SQLite, batch-mode table copies
-- included (captured by tests/fixtures/alembic/generate_steps.py). `-- rust:` lines run Rust code.
CREATE TABLE _alembic_tmp_jobs (
	id VARCHAR(64) NOT NULL, 
	type VARCHAR(64) NOT NULL, 
	status VARCHAR(32) NOT NULL, 
	priority INTEGER NOT NULL, 
	payload JSON NOT NULL, 
	attempts INTEGER DEFAULT 0 NOT NULL, 
	max_attempts INTEGER NOT NULL, 
	asset_id VARCHAR(64), 
	locked_by VARCHAR(128), 
	locked_at DATETIME, 
	run_after DATETIME, 
	error TEXT, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	abandoned INTEGER DEFAULT 0 NOT NULL, 
	PRIMARY KEY (id), 
	FOREIGN KEY(asset_id) REFERENCES assets (id) ON DELETE SET NULL
);
INSERT INTO _alembic_tmp_jobs (id, type, status, priority, payload, attempts, max_attempts, asset_id, locked_by, locked_at, run_after, error, created_at, updated_at) SELECT jobs.id, jobs.type, jobs.status, jobs.priority, jobs.payload, jobs.attempts, jobs.max_attempts, jobs.asset_id, jobs.locked_by, jobs.locked_at, jobs.run_after, jobs.error, jobs.created_at, jobs.updated_at 
FROM jobs;
DROP TABLE jobs;
ALTER TABLE _alembic_tmp_jobs RENAME TO jobs;
CREATE INDEX ix_jobs_claim ON jobs (status, run_after, priority, created_at);
CREATE INDEX ix_jobs_asset_id ON jobs (asset_id);
