ALTER TABLE servers ADD COLUMN max_users INTEGER NOT NULL DEFAULT 0 CHECK(max_users >= 0);
CREATE TABLE server_capacity_reservations (
        server_id INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        token TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
        PRIMARY KEY(server_id, token));
CREATE INDEX idx_capacity_active_keys ON vpn_keys(server_id, user_id, expires_at);
UPDATE settings SET value='' WHERE key='yadreno_admin_api_key';
UPDATE settings SET value='0' WHERE key='update_notifications_enabled';
