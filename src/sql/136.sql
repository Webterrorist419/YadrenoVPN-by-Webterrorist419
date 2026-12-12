ALTER TABLE tariffs ADD COLUMN is_deleted INTEGER NOT NULL DEFAULT 0 CHECK(is_deleted IN (0, 1));
ALTER TABLE users ADD COLUMN deletion_pending INTEGER NOT NULL DEFAULT 0 CHECK(deletion_pending IN (0, 1));
