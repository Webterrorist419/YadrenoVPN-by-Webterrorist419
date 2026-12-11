"""Atomic credentials, recovery proofs and sessions for an existing account owner."""
from __future__ import annotations

import hmac
import sqlite3

from core.results import CoreError
from .connection import get_db
from .db_users import _insert_user_with_conn

__all__ = [
    'get_account_credentials', 'get_login_credentials', 'get_legacy_credentials',
    'register_login', 'write_login', 'rotate_recovery', 'reset_login_password',
    'issue_email_token', 'consume_email_verification', 'remove_recovery_email',
    'create_account_session', 'get_account_session', 'revoke_account_session',
    'consume_auth_limits',
]


def get_account_credentials(user_id: int) -> dict | None:
    with get_db() as conn:
        row = conn.execute('SELECT * FROM account_credentials WHERE user_id=?', (user_id,)).fetchone()
        return dict(row) if row else None


def _find_credentials(field, value, *, legacy=False):
    with get_db() as conn:
        scope = 'AND c.login IS NULL' if legacy else ''
        row = conn.execute(f"""SELECT c.*, u.is_banned, u.deletion_pending, u.merged_into_user_id
            FROM account_credentials c JOIN users u ON u.id=c.user_id
            WHERE c.{field}=? {scope}""", (value,)).fetchone()
        return dict(row) if row else None


def get_login_credentials(login: str) -> dict | None:
    return _find_credentials('login', login)


def get_legacy_credentials(phone: str) -> dict | None:
    return _find_credentials('phone', phone, legacy=True)


def _assert_active_owner(conn, user_id):
    row = conn.execute("SELECT id FROM users WHERE id=? AND is_banned=0 AND deletion_pending=0 "
                       "AND merged_into_user_id IS NULL", (user_id,)).fetchone()
    if row is None:
        raise CoreError('authentication_failed')


def _invalidate_access(conn, user_id, now):
    conn.execute('UPDATE account_sessions SET revoked_at=? WHERE user_id=? AND revoked_at IS NULL', (now, user_id))
    conn.execute('DELETE FROM account_email_tokens WHERE user_id=?', (user_id,))


def _assert_session(conn, user_id, session_hash, now, require_telegram=False):
    session = _session_with_conn(conn, session_hash, now)
    if not session or session['user_id'] != user_id:
        raise CoreError('authentication_required')
    if require_telegram and (session['authentication_method'] != 'telegram' or not session['telegram_id']
                             or session['authenticated_at'] < now - 300):
        raise CoreError('reauthentication_required')
    return session


def _assert_version(conn, user_id, expected_version):
    _assert_active_owner(conn, user_id)
    row = conn.execute('SELECT * FROM account_credentials WHERE user_id=?', (user_id,)).fetchone()
    if (row['version'] if row else 0) != expected_version:
        raise CoreError('credentials_changed')
    return row


def register_login(*, login, password_hash, recovery_hash, now, referral_code=None):
    try:
        with get_db() as conn:
            conn.execute('BEGIN IMMEDIATE')
            user_id = _insert_user_with_conn(conn, None)['id']
            conn.execute("""INSERT INTO account_credentials
                (user_id,login,password_hash,recovery_hash,terms_accepted_at,updated_at)
                VALUES (?,?,?,?,?,?)""", (user_id, login, password_hash, recovery_hash, now, now))
            if referral_code:
                referrer = conn.execute('SELECT id FROM users WHERE referral_code=? AND deletion_pending=0',
                                        (referral_code,)).fetchone()
                if referrer and referrer['id'] != user_id:
                    from .db_users import set_user_referrer
                    set_user_referrer(user_id, referrer['id'], is_new_registration=True, _conn=conn)
            return user_id
    except sqlite3.IntegrityError as exc:
        if 'account_credentials.login' in str(exc):
            raise CoreError('registration_failed') from None
        raise


def write_login(*, user_id, expected_version, login, password_hash, recovery_hash, now,
                session_hash=None, require_telegram=False, legacy=False):
    """The caller proves a password or a fresh Telegram session before changing credentials."""
    try:
        with get_db() as conn:
            conn.execute('BEGIN IMMEDIATE')
            row = _assert_version(conn, user_id, expected_version)
            if legacy:
                if not row or row['login'] is not None or not row['phone']:
                    raise CoreError('authentication_failed')
            else:
                _assert_session(conn, user_id, session_hash, now, require_telegram)
            conn.execute("""INSERT INTO account_credentials
                (user_id,login,password_hash,recovery_hash,terms_accepted_at,updated_at,version)
                VALUES (?,?,?,?,?,?,?) ON CONFLICT(user_id) DO UPDATE SET
                login=excluded.login, password_hash=excluded.password_hash, phone=NULL, phone_verified=0,
                recovery_hash=excluded.recovery_hash, updated_at=excluded.updated_at, version=excluded.version,
                terms_accepted_at=COALESCE(account_credentials.terms_accepted_at,excluded.terms_accepted_at)""",
                         (user_id, login, password_hash, recovery_hash, now, now, expected_version + 1))
            _invalidate_access(conn, user_id, now)
            return expected_version + 1
    except sqlite3.IntegrityError as exc:
        if 'account_credentials.login' in str(exc):
            raise CoreError('login_unavailable') from None
        raise


def rotate_recovery(*, user_id, expected_version, session_hash, recovery_hash, now):
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        _assert_version(conn, user_id, expected_version)
        _assert_session(conn, user_id, session_hash, now)
        conn.execute('UPDATE account_credentials SET recovery_hash=? WHERE user_id=?', (recovery_hash, user_id))


def _email_enabled(conn):
    row = conn.execute("SELECT value FROM settings WHERE key='web_recovery_email_enabled'").fetchone()
    return row is not None and row['value'] == '1'


def issue_email_token(*, user_id, expected_version, token_id, token_hash, email, purpose, now, expires_at,
                      session_hash=None):
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        if not _email_enabled(conn):
            raise CoreError('recovery_unavailable')
        row = _assert_version(conn, user_id, expected_version)
        if not row or not row['login']:
            raise CoreError('authentication_failed')
        if purpose == 'verify':
            _assert_session(conn, user_id, session_hash, now)
        elif row['recovery_email'] != email:
            raise CoreError('authentication_failed')
        conn.execute('DELETE FROM account_email_tokens WHERE expires_at<=?', (now,))
        conn.execute("""INSERT INTO account_email_tokens
            (id,token_hash,user_id,credential_version,purpose,email,expires_at) VALUES (?,?,?,?,?,?,?)
            ON CONFLICT(user_id,purpose) DO UPDATE SET id=excluded.id,token_hash=excluded.token_hash,
                credential_version=excluded.credential_version,email=excluded.email,expires_at=excluded.expires_at""",
                     (token_id, token_hash, user_id, expected_version, purpose, email, expires_at))


def _email_proof(conn, *, token_id, token_hash, purpose, now):
    if not _email_enabled(conn):
        raise CoreError('recovery_unavailable')
    row = conn.execute('SELECT * FROM account_email_tokens WHERE id=? AND purpose=? AND expires_at>?',
                       (token_id, purpose, now)).fetchone()
    if not row or not hmac.compare_digest(row['token_hash'], token_hash):
        raise CoreError('authentication_failed')
    return row


def consume_email_verification(*, token_id, token_hash, now):
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        proof = _email_proof(conn, token_id=token_id, token_hash=token_hash, purpose='verify', now=now)
        _assert_version(conn, proof['user_id'], proof['credential_version'])
        conn.execute('UPDATE account_credentials SET recovery_email=? WHERE user_id=?',
                     (proof['email'], proof['user_id']))
        conn.execute('DELETE FROM account_email_tokens WHERE user_id=?', (proof['user_id'],))


def remove_recovery_email(*, user_id, expected_version, session_hash, now):
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        _assert_version(conn, user_id, expected_version)
        _assert_session(conn, user_id, session_hash, now)
        conn.execute('UPDATE account_credentials SET recovery_email=NULL WHERE user_id=?', (user_id,))
        conn.execute('DELETE FROM account_email_tokens WHERE user_id=?', (user_id,))


def reset_login_password(*, user_id, expected_version, password_hash, recovery_hash, now,
                         old_recovery_hash=None, token_id=None, token_hash=None, telegram_session=None):
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        if token_id:
            proof = _email_proof(conn, token_id=token_id, token_hash=token_hash, purpose='reset', now=now)
            user_id, expected_version = proof['user_id'], proof['credential_version']
        row = _assert_version(conn, user_id, expected_version)
        if not row or not row['login']:
            raise CoreError('authentication_failed')
        if token_id:
            valid = row['recovery_email'] == proof['email']
        elif telegram_session:
            _assert_session(conn, user_id, telegram_session, now, require_telegram=True)
            valid = True
        else:
            valid = bool(row['recovery_hash'] and old_recovery_hash
                         and hmac.compare_digest(row['recovery_hash'], old_recovery_hash))
        if not valid:
            raise CoreError('authentication_failed')
        conn.execute("""UPDATE account_credentials SET password_hash=?, recovery_hash=?, updated_at=?,
            version=version+1 WHERE user_id=?""", (password_hash, recovery_hash, now, user_id))
        _invalidate_access(conn, user_id, now)


def create_account_session(
    *, user_id: int, source: str, expected_version: int, token_hash: str,
    csrf_hash: str, now: int, expires_at: int, authentication_method: str = 'password',
) -> dict:
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        row = conn.execute(
            'SELECT u.*, COALESCE(c.version, 0) AS credential_version FROM users u '
            'LEFT JOIN account_credentials c ON c.user_id = u.id WHERE u.id = ?', (user_id,),
        ).fetchone()
        if row is None or row['is_banned'] or row['deletion_pending'] or row['merged_into_user_id'] is not None:
            raise CoreError('authentication_failed')
        if row['credential_version'] != expected_version:
            raise CoreError('credentials_changed')
        conn.execute(
            'INSERT INTO account_sessions(token_hash, csrf_hash, user_id, source, credential_version, '
            'created_at, authenticated_at, expires_at, authentication_method) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)',
            (token_hash, csrf_hash, user_id, source, expected_version, now, now, expires_at, authentication_method),
        )
        from .db_account_retention import touch_activity
        touch_activity(user_id, now=now, conn=conn)
        return dict(row)


def _session_with_conn(conn, token_hash, now):
    return conn.execute(
        'SELECT s.*, u.telegram_id, u.last_activity_at FROM account_sessions s JOIN users u ON u.id = s.user_id '
        'LEFT JOIN account_credentials c ON c.user_id = s.user_id '
        'WHERE s.token_hash = ? AND s.expires_at > ? AND s.revoked_at IS NULL '
        'AND u.is_banned = 0 AND u.deletion_pending = 0 AND u.merged_into_user_id IS NULL '
        'AND s.credential_version = COALESCE(c.version, 0)', (token_hash, now),
    ).fetchone()


def get_account_session(token_hash: str, now: int) -> dict | None:
    with get_db() as conn:
        row = _session_with_conn(conn, token_hash, now)
        if row and now - (row['last_activity_at'] or 0) >= 300:
            from .db_account_retention import touch_activity
            touch_activity(row['user_id'], now=now, conn=conn)
        return dict(row) if row else None


def revoke_account_session(token_hash: str, now: int) -> None:
    with get_db() as conn:
        conn.execute('UPDATE account_sessions SET revoked_at = ? WHERE token_hash = ?', (now, token_hash))


def consume_auth_limits(buckets: list[tuple[str, int, int]], now: int) -> bool:
    """Check and consume every shared budget atomically; keys contain no raw PII."""
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        states = []
        for key, limit, seconds in buckets:
            row = conn.execute('SELECT * FROM auth_rate_limits WHERE bucket = ?', (key,)).fetchone()
            start, count = (row['window_start'], row['count']) if row else (now, 0)
            if now - start >= seconds:
                start, count = now, 0
            if count >= limit:
                return False
            states.append((key, start, count + 1))
        conn.executemany(
            'INSERT INTO auth_rate_limits(bucket, window_start, count) VALUES (?, ?, ?) '
            'ON CONFLICT(bucket) DO UPDATE SET window_start = excluded.window_start, count = excluded.count',
            states,
        )
        conn.execute('DELETE FROM auth_rate_limits WHERE window_start < ?', (now - 86400,))
        return True
