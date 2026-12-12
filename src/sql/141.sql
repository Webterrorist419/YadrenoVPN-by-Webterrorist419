ALTER TABLE users ADD COLUMN last_activity_at INTEGER;
ALTER TABLE users ADD COLUMN auto_deletion_pending INTEGER NOT NULL DEFAULT 0 CHECK(auto_deletion_pending IN (0,1));
UPDATE users SET last_activity_at=CAST(strftime('%s','now') AS INTEGER);
CREATE INDEX idx_account_retention_activity ON users(last_activity_at, id) WHERE merged_into_user_id IS NULL;
CREATE TABLE account_cleanup_runs (
        id INTEGER PRIMARY KEY, started_at INTEGER NOT NULL, finished_at INTEGER,
        examined INTEGER NOT NULL DEFAULT 0, removed INTEGER NOT NULL DEFAULT 0,
        deferred INTEGER NOT NULL DEFAULT 0, errors INTEGER NOT NULL DEFAULT 0
    );
