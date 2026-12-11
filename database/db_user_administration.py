"""Transactional account removal, including merged aliases and dependent rows."""
from __future__ import annotations

from .connection import get_db

__all__ = ['get_user_deletion_snapshot', 'begin_user_deletion', 'finish_user_deletion']


def _snapshot(conn, user_id):
    user = conn.execute('SELECT * FROM users WHERE id=? AND merged_into_user_id IS NULL',
                        (int(user_id),)).fetchone()
    if user is None:
        return None
    accounts = conn.execute('''WITH RECURSIVE accounts(id) AS (
        SELECT id FROM users WHERE id=?
        UNION SELECT u.id FROM users u JOIN accounts a ON u.merged_into_user_id=a.id
    ) SELECT u.* FROM users u JOIN accounts a ON a.id=u.id ORDER BY u.id''',
        (int(user_id),)).fetchall()
    ids = tuple(row['id'] for row in accounts)
    slots = ','.join('?' for _ in ids)
    keys = conn.execute(f'SELECT * FROM vpn_keys WHERE user_id IN ({slots}) ORDER BY id', ids).fetchall()
    payments = conn.execute(f'SELECT COUNT(*) FROM payments WHERE user_id IN ({slots})', ids).fetchone()[0]
    return {'user': dict(user), 'accounts': [dict(row) for row in accounts],
            'keys': [dict(row) for row in keys], 'payment_count': payments}


def get_user_deletion_snapshot(user_id: int):
    with get_db() as conn:
        return _snapshot(conn, user_id)


def begin_user_deletion(user_id: int, *, retention=None, verified=None):
    """Persist the access block before network cleanup so a restart is safe."""
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        snapshot = _snapshot(conn, user_id)
        if snapshot is None:
            return None
        if retention is not None:
            from .db_account_retention import eligible_with_conn
            if ({_binding(key) for key in snapshot['keys']} != verified
                    or not eligible_with_conn(conn, snapshot, **retention)):
                return None
        ids = tuple(row['id'] for row in snapshot['accounts'])
        slots = ','.join('?' for _ in ids)
        conn.execute(f'UPDATE users SET is_banned=1, deletion_pending=1, auto_deletion_pending=? WHERE id IN ({slots})',
                     (int(retention is not None), *ids))
        conn.execute(f'''UPDATE account_sessions SET revoked_at=CAST(strftime('%s','now') AS INTEGER)
            WHERE user_id IN ({slots}) AND revoked_at IS NULL''', ids)
        return _snapshot(conn, user_id)


def _binding(key):
    return tuple(key.get(name) for name in ('id', 'user_id', 'server_id', 'panel_email', 'sub_id'))


def finish_user_deletion(user_id: int, expected: dict, *, retention=None, cleanup_run_id=None) -> bool:
    """Delete only after every current binding was covered by remote cleanup."""
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        current = _snapshot(conn, user_id)
        if current is None:
            return False
        if retention is not None:
            from .db_account_retention import eligible_with_conn
            if not eligible_with_conn(conn, current, **retention):
                return False
        ids = tuple(row['id'] for row in current['accounts'])
        if (set(ids) != {row['id'] for row in expected['accounts']}
                or not all(row['deletion_pending'] for row in current['accounts'])
                or not {_binding(key) for key in current['keys']}.issubset(
                    {_binding(key) for key in expected['keys']})):
            raise ValueError('Account changed during deletion; cleanup must be retried')
        slots = ','.join('?' for _ in ids)
        orders = f'SELECT order_id FROM payments WHERE user_id IN ({slots})'
        keys = f'SELECT id FROM vpn_keys WHERE user_id IN ({slots})'
        # Preserve unrelated accounts and their payment/audit rows.
        conn.execute(f'UPDATE users SET referred_by=NULL WHERE referred_by IN ({slots})', ids)
        conn.execute(f'''DELETE FROM account_link_requests WHERE user_id IN ({slots})
            OR target_user_id IN ({slots}) OR session_hash IN
            (SELECT token_hash FROM account_sessions WHERE user_id IN ({slots}))''', ids * 3)
        conn.execute(f'UPDATE account_operations SET order_id=NULL WHERE order_id IN ({orders})', ids)
        conn.execute(f'UPDATE payment_offers SET order_id=NULL WHERE order_id IN ({orders})', ids)
        if retention is None:
            conn.execute(f'DELETE FROM payment_order_terms WHERE order_id IN ({orders})', ids)
        conn.execute(f'UPDATE payments SET vpn_key_id=NULL WHERE vpn_key_id IN ({keys})', ids)
        conn.execute(f'DELETE FROM notification_log WHERE vpn_key_id IN ({keys})', ids)
        conn.execute(f'DELETE FROM vpn_keys WHERE user_id IN ({slots})', ids)
        if retention is None:
            conn.execute(f'DELETE FROM payments WHERE user_id IN ({slots})', ids)
        elif current['payment_count']:
            # Keep order and provider identities in the live ledger so replayed
            # notifications cannot recreate a payment. This owner cannot sign in.
            conn.execute("""INSERT OR IGNORE INTO users (id,is_banned,merged_into_user_id,account_name)
                VALUES(0,1,0,'Архив платежей')""")
            conn.execute(f"""UPDATE payments SET user_id=0, success_target_json='{{}}', cancel_target_json='{{}}'
                WHERE user_id IN ({slots})""", ids)
        conn.execute(f'DELETE FROM referral_stats WHERE referrer_id IN ({slots}) OR referral_id IN ({slots})', ids * 2)
        conn.execute(f'DELETE FROM extension_core_operations WHERE target_user_id IN ({slots})', ids)
        for table in ('account_operations', 'payment_offers', 'account_sessions',
                      'account_credentials', 'auth_challenges', 'module_uploads',
                      'module_webhook_bindings', 'balance_operations', 'key_operation_log',
                      'extension_scheduled_tasks', 'promo_link_visits'):
            if retention is None or table != 'balance_operations':
                conn.execute(f'DELETE FROM {table} WHERE user_id IN ({slots})', ids)
        cursor = conn.execute(f'DELETE FROM users WHERE id IN ({slots})', ids)
        if cursor.rowcount != len(ids):
            raise RuntimeError('Unexpected account deletion count')
        if cleanup_run_id is not None:
            conn.execute('UPDATE account_cleanup_runs SET removed=removed+1 WHERE id=?', (cleanup_run_id,))
        return True
