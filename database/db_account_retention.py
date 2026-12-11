"""Account-retention eligibility and a persistent journal in the instance database."""
from __future__ import annotations

import time

from .connection import get_db


TERMINAL_PAYMENTS = ('paid', 'cancelled', 'canceled', 'failed', 'refunded')


def touch_activity(user_id, *, now=None, conn=None):
    now = int(time.time()) if now is None else now
    if conn is None:
        with get_db() as conn:
            return touch_activity(user_id, now=now, conn=conn)
    conn.execute("""UPDATE users SET last_activity_at=?
        WHERE id=? AND deletion_pending=0 AND COALESCE(last_activity_at,0)<?""", (now, user_id, now - 300))


def settings():
    from .db_settings import get_setting

    def bounded(name, default):
        try:
            value = int(get_setting('account_cleanup_' + name, str(default)))
            if 1 <= value <= 3650:
                return value
        except (ValueError, TypeError):
            pass
        return default

    return {'enabled': get_setting('account_cleanup_enabled', '0') == '1',
            'days': bounded('days', 30), 'interval': bounded('interval', 1)}


def eligible_with_conn(conn, snapshot, cutoff, admin_ids, *, now):
    """Run again immediately before acquiring the durable deletion fence."""
    for user in snapshot['accounts']:
        activity = user['last_activity_at']
        if activity is None:
            activity = conn.execute("SELECT CAST(strftime('%s',?) AS INTEGER)", (user['created_at'],)).fetchone()[0]
        if (user['telegram_id'] in admin_ids or activity is None or activity > cutoff
                or int(user['personal_balance'] or 0) > 0
                or (user['deletion_pending'] and not user['auto_deletion_pending'])):
            return False
    key_ids = [key['id'] for key in snapshot['keys']]
    if key_ids:
        slots = ','.join('?' for _ in key_ids)
        if conn.execute(f"""SELECT 1 FROM vpn_keys k WHERE k.id IN ({slots}) AND (
            COALESCE(k.panel_last_activity_at,0)>?
            OR (k.first_use_duration_ms IS NOT NULL AND COALESCE(k.panel_term_expiry_ms,0)<=0)
            OR (k.first_use_duration_ms IS NULL AND (k.expires_at IS NULL
                OR COALESCE(CAST(strftime('%s',k.expires_at) AS INTEGER),9223372036854775807)>?))
            OR (k.server_id IS NULL AND EXISTS (SELECT 1 FROM payments p
                WHERE p.vpn_key_id=k.id AND p.status='paid'))
            OR (k.server_id IS NOT NULL AND EXISTS (SELECT 1 FROM vpn_keys other
                WHERE other.server_id=k.server_id AND other.panel_email=k.panel_email COLLATE NOCASE
                AND other.user_id<>k.user_id))) LIMIT 1""", (*key_ids, cutoff, now)).fetchone():
            return False
        from .db_key_operations import _assert_key_mutation_ready
        from core.results import CoreError
        try:
            for key_id in key_ids:
                _assert_key_mutation_ready(conn, key_id)
        except CoreError:
            return False
    ids = [row['id'] for row in snapshot['accounts']]
    slots = ','.join('?' for _ in ids)
    statuses = ','.join('?' for _ in TERMINAL_PAYMENTS)
    return not conn.execute(f"""SELECT 1 FROM payments p
        LEFT JOIN payment_provider_orders provider ON provider.order_id=p.order_id
        WHERE p.user_id IN ({slots}) AND (
            COALESCE(p.status,'') NOT IN ({statuses})
            OR p.status='paid' AND COALESCE(p.fulfillment_status,'')<>'completed'
            OR CAST(strftime('%s',p.paid_at) AS INTEGER)>? AND p.status='paid'
            OR provider.status IN ('refund_pending','refunding','pending_refund')
            OR provider.status IN ('pending','processing') AND p.status<>'paid')
        LIMIT 1""", (*ids, *TERMINAL_PAYMENTS, cutoff)).fetchone()


def candidates(cutoff, admin_ids, *, after=0, limit=500, now=None):
    from .db_user_administration import _snapshot
    now = int(time.time()) if now is None else now
    with get_db() as conn:
        rows = conn.execute("""SELECT id FROM users
            WHERE id>? AND merged_into_user_id IS NULL AND COALESCE(personal_balance,0)<=0
            AND (deletion_pending=0 OR auto_deletion_pending=1)
            AND COALESCE(last_activity_at,CAST(strftime('%s',created_at) AS INTEGER))<=?
            ORDER BY id LIMIT ?""", (after, cutoff, limit)).fetchall()
        snapshots = []
        for row in rows:
            snapshot = _snapshot(conn, row['id'])
            if snapshot and eligible_with_conn(conn, snapshot, cutoff, admin_ids, now=now):
                snapshots.append(snapshot)
        return snapshots, rows[-1]['id'] if rows else None


def begin_run(interval, now):
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        last = conn.execute('SELECT MAX(started_at) FROM account_cleanup_runs').fetchone()[0]
        if last is not None and last > now - interval * 86400:
            return None
        conn.execute('DELETE FROM account_email_tokens WHERE expires_at<=?', (now,))
        return conn.execute('INSERT INTO account_cleanup_runs(started_at) VALUES (?)', (now,)).lastrowid


def record_progress(run_id, *, examined=0, removed=0, deferred=0, errors=0, done=False):
    with get_db() as conn:
        conn.execute("""UPDATE account_cleanup_runs SET examined=examined+?,removed=removed+?,
            deferred=deferred+?,errors=errors+?, finished_at=COALESCE(?,finished_at) WHERE id=?""",
            (examined, removed, deferred, errors, int(time.time()) if done else None, run_id))


def journal():
    with get_db() as conn:
        total = conn.execute('SELECT COALESCE(SUM(removed),0) FROM account_cleanup_runs').fetchone()[0]
        rows = conn.execute('SELECT * FROM account_cleanup_runs ORDER BY id DESC LIMIT 10').fetchall()
        return total, [dict(row) for row in rows]
