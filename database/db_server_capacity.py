"""Atomic admission for new users; renewals keep their existing server."""
from .connection import get_db

__all__ = ['ServerCapacityError', 'server_capacity', 'filter_available_servers',
           'reserve_server_slot', 'release_server_slot', 'set_server_user_limit']


class ServerCapacityError(RuntimeError):
    pass


def _users(conn, server_id):
    return {row[0] for row in conn.execute('''
        SELECT user_id FROM vpn_keys WHERE server_id = ?
          AND (expires_at IS NULL OR julianday(expires_at) > julianday('now'))
        UNION SELECT user_id FROM server_capacity_reservations WHERE server_id = ?
    ''', (server_id, server_id))}


def server_capacity(server_id, *, user_id=None):
    with get_db() as conn:
        server = conn.execute('SELECT max_users, is_active FROM servers WHERE id = ?', (server_id,)).fetchone()
        if not server:
            return {'available': False, 'users': 0, 'limit': 0, 'pending': 0}
        users = _users(conn, server_id)
        pending = conn.execute('SELECT COUNT(*) FROM server_capacity_reservations WHERE server_id=?', (server_id,)).fetchone()[0]
        limit = server['max_users']
        return {'available': bool(server['is_active'] and (not limit or user_id in users or len(users) < limit)),
                'users': len(users), 'limit': limit, 'pending': pending}


def filter_available_servers(servers, *, user_id=None):
    result = []
    for server in servers:
        state = server_capacity(server['id'], user_id=user_id)
        if state['available']:
            result.append((state['users'] / state['limit'] if state['limit'] else 0,
                           state['users'], int(server['id']), server))
    return [item[-1] for item in sorted(result, key=lambda item: item[:3])]


def set_server_user_limit(server_id, limit):
    if type(limit) is not int or not 0 <= limit <= 10000000:
        raise ValueError('Лимит должен быть целым числом от 0 до 10000000')
    with get_db() as conn:
        return conn.execute('UPDATE servers SET max_users=? WHERE id=?', (limit, server_id)).rowcount == 1


def reserve_server_slot(server_id, user_id, token):
    if not isinstance(token, str) or not 1 <= len(token) <= 200:
        raise ValueError('Invalid reservation identity')
    with get_db() as conn:
        conn.execute('BEGIN IMMEDIATE')
        server = conn.execute('SELECT max_users, is_active FROM servers WHERE id=?', (server_id,)).fetchone()
        users = _users(conn, server_id)
        if not server or not server['is_active'] or (server['max_users'] and user_id not in users and len(users) >= server['max_users']):
            raise ServerCapacityError('Сервер заполнен или отключён. Выберите другой сервер.')
        previous = conn.execute('SELECT user_id FROM server_capacity_reservations WHERE server_id=? AND token=?', (server_id, token)).fetchone()
        if previous and previous['user_id'] != user_id:
            raise ServerCapacityError('Reservation owner mismatch')
        conn.execute('INSERT OR IGNORE INTO server_capacity_reservations(server_id,user_id,token) VALUES (?,?,?)', (server_id, user_id, token))


def release_server_slot(server_id, token):
    with get_db() as conn:
        conn.execute('DELETE FROM server_capacity_reservations WHERE server_id=? AND token=?', (server_id, token))
