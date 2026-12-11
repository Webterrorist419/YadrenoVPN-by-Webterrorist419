"""Observe delayed subscriptions without owning their activation or expiry."""
from __future__ import annotations

import asyncio
import time

from core.tariff_terms import panel_state
from database.connection import get_db


def last_activity(record):
    value = record.get('lastOnline') or record.get('last_online')
    return value // 1000 if type(value) is int and value > 0 else None


def _update_row(conn, key, *, expiry, enabled, used, limit, online, checked):
    if key.get('first_use_duration_ms'):
        conn.execute("""UPDATE vpn_keys SET panel_term_expiry_ms=?,panel_term_enabled=?,panel_term_checked_at=?,
            expires_at=CASE WHEN ? IS NULL THEN expires_at
                WHEN ?>0 THEN datetime(? / 1000, 'unixepoch') ELSE NULL END,
            traffic_used=COALESCE(?,traffic_used),traffic_limit=COALESCE(?,traffic_limit),
            traffic_updated_at=CASE WHEN ? IS NULL THEN traffic_updated_at ELSE CURRENT_TIMESTAMP END,
            panel_last_activity_at=MAX(COALESCE(panel_last_activity_at,0),COALESCE(?,0))
            WHERE id=? AND server_id=? AND panel_email=? AND sub_id=?
            AND COALESCE(panel_term_checked_at,0)<=?""",
            (expiry, enabled, checked, expiry, expiry, expiry, used, limit, used, online,
             key['id'], key['server_id'], key['panel_email'], key['sub_id'], checked))
    elif online:
        conn.execute("""UPDATE vpn_keys SET panel_last_activity_at=?
            WHERE id=? AND server_id=? AND panel_email=? AND sub_id=?
            AND COALESCE(panel_last_activity_at,0)<?""",
            (online, key['id'], key['server_id'], key['panel_email'], key['sub_id'], online))


def save_observations(keys, collection, *, checked=None):
    """Reuse the existing paged client data without extra panel traffic."""
    checked = int(time.time()) if checked is None else checked
    with get_db() as conn:
        for key in keys:
            snapshot = collection.snapshots.get(key.get('server_id'))
            state = snapshot.get_client(key.get('panel_email')) if snapshot else None
            known = state is not None and state.sub_id == key.get('sub_id')
            _update_row(conn, key, expiry=state.expiry_time if known else None,
                        enabled=int(state.enable) if known else None,
                        used=state.traffic_used if known and state.traffic_known else None,
                        limit=state.total_gb if known else None,
                        online=last_activity(state.client) if known else None, checked=checked)


def save_provisioned_state(key, snapshot):
    from bot.services.panel_sync import SnapshotCollection
    save_observations([key], SnapshotCollection(snapshots={key['server_id']: snapshot}))


_refresh_slots = asyncio.Semaphore(4)


async def refresh_term(key):
    """A detail view can refresh stale data. List views use the normal shared snapshot."""
    if (not key.get('first_use_duration_ms') or not key.get('server_id')
            or time.time() - (key.get('panel_term_checked_at') or 0) < 60):
        return key
    from bot.services.user_locks import user_locks
    from bot.services.vpn_api import get_client
    from database.requests import get_vpn_key_by_id
    async with user_locks[key['user_id']]:
        fresh = get_vpn_key_by_id(key['id'])
        if fresh and fresh['user_id'] != key['user_id']:
            from core.results import CoreError
            raise CoreError('access_denied')
        if not fresh or time.time() - (fresh.get('panel_term_checked_at') or 0) < 60:
            return fresh or key
        key = fresh
        checked = int(time.time())
        expiry = enabled = used = limit = online = None
        try:
            async with _refresh_slots:
                client = await get_client(key['server_id'])
                record = await client.get_client_stats(key['panel_email'])
            if record and record.get('subId') == key['sub_id']:
                expiry = record['expiryTime']
                enabled = int(record['enable']) if type(record.get('enable')) is bool else None
                used, limit, online = record['traffic_used'], record['total'], last_activity(record)
        except Exception:
            pass
        with get_db() as conn:
            _update_row(conn, key, expiry=expiry, enabled=enabled, used=used, limit=limit, online=online, checked=checked)
        return get_vpn_key_by_id(key['id']) or key


async def sync_managed_term(key, snapshot, *, dry_run=False):
    """Restrict membership only. A periodic pass must never renew or disable a timed key."""
    from bot.services.vpn_api import _empty_sync_stats, get_client
    stats = _empty_sync_stats()
    try:
        client = await get_client(key['server_id'])
        snapshot = snapshot or await client.get_sync_snapshot()
        state = snapshot.get_client(key['panel_email'])
        if not state or state.sub_id != key['sub_id']:
            stats['errors'] = 1
            return stats
        expiry = state.expiry_time
        status = panel_state({**key, 'panel_term_expiry_ms': expiry, 'panel_term_enabled': int(state.enable),
                              'panel_term_checked_at': int(time.time())})
        attach = ({row['id'] for row in snapshot.inbounds} - state.inbound_ids
                  if status in {'active', 'awaiting_first_use'} and not key.get('is_banned') else set())
        for operation, ids, counter in ((client.bulk_detach_clients, state.out_of_scope_inbound_ids, 'deleted'),
                                        (client.bulk_attach_clients, attach, 'created')):
            if ids:
                if dry_run or key['panel_email'].lower() in {item.lower() for item in
                        await operation([key['panel_email']], ids)}:
                    stats[counter] = len(ids)
                else:
                    stats['errors'] += 1
        if key.get('is_banned') and state.enable:
            if dry_run or await client.bulk_set_clients_enabled([key['panel_email']], enable=False):
                stats['disabled'] = 1
            else:
                stats['errors'] += 1
        if not dry_run:
            save_provisioned_state(key, snapshot)
        stats['ok'] = int(not stats['errors'])
    except Exception:
        stats['errors'] = 1
    return stats
