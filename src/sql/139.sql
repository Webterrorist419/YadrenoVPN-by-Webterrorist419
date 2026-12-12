CREATE TABLE account_credentials_v139 (
        user_id INTEGER PRIMARY KEY REFERENCES users(id),
        phone TEXT UNIQUE,
        password_hash TEXT NOT NULL,
        phone_verified INTEGER NOT NULL DEFAULT 0 CHECK(phone_verified IN (0, 1)),
        version INTEGER NOT NULL DEFAULT 1,
        updated_at INTEGER NOT NULL,
        login TEXT COLLATE NOCASE UNIQUE,
        recovery_hash TEXT,
        recovery_email TEXT,
        terms_accepted_at INTEGER,
        CHECK(login IS NOT NULL OR phone IS NOT NULL)
    );
INSERT INTO account_credentials_v139
        (user_id,phone,password_hash,phone_verified,version,updated_at)
        SELECT user_id,phone,password_hash,phone_verified,version,updated_at FROM account_credentials;
DROP TABLE account_credentials;
ALTER TABLE account_credentials_v139 RENAME TO account_credentials;
CREATE TABLE account_email_tokens (
        id TEXT PRIMARY KEY, token_hash TEXT NOT NULL,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        credential_version INTEGER NOT NULL,
        purpose TEXT NOT NULL CHECK(purpose IN ('verify', 'reset')),
        email TEXT NOT NULL, expires_at INTEGER NOT NULL,
        UNIQUE(user_id, purpose)
    );
CREATE INDEX idx_account_email_expiry ON account_email_tokens(expires_at);
ALTER TABLE account_link_requests ADD COLUMN telegram_reference_hash TEXT;
CREATE UNIQUE INDEX idx_telegram_link_reference ON account_link_requests(telegram_reference_hash);
DELETE FROM account_link_requests WHERE state <> 'completed';
DELETE FROM auth_challenges;
