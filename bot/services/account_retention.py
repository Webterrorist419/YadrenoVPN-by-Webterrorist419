"""Delete dormant accounts only after a recent, identity-checked panel read."""
from __future__ import annotations

import logging
import time

from bot.services.panel_sync_coordinator import regular_panel_operation
from bot.services.panel_terms import last_activity
from bot.services.user_locks import user_locks
from bot.services.vpn_api import get_client
from bot.utils.panel_email import is_managed_key
from database import db_account_retention as storage
from database.db_user_administration import _binding, begin_user_deletion, finish_user_deletion, get_user_deletion_snapshot

logger = logging.getLogger(__name__)


def _policy(settings, now):
    from config import ADMIN_IDS
    return {'cutoff': now - settings['days'] * 86400, 'admin_ids': frozenset(ADMIN_IDS), 'now': now}


async def _check_panel(snapshot, policy):
    """Return only remotely confirmed idle bindings. Any uncertainty defers the account."""
    borrowers = {}
    for key in snapshot['keys']:
        if not key.get('server_id'):
            continue
        if not is_managed_key(key):
            return None
        server_id, email = key['server_id'], key['panel_email']
        identity = (server_id, email)
        if identity in borrowers:
            continue
        client = await get_client(server_id)
        current = await client._get_client_record(email)
        if current is None:
            continue
        record, _ = client._split_record(current)
        if record.get('email') != email or record.get('subId') != key['sub_id']:
            return None
        stats = await client.get_client_stats(email)
        if stats is None or stats.get('subId') not in (None, '', key['sub_id']):
            return None
        record_expiry, effective_expiry = record.get('expiryTime'), stats.get('expiryTime')
        # A paid delayed term is protected even when the panel has disabled it manually.
        if (type(record_expiry) is not int or type(effective_expiry) is not int
                or not 0 < effective_expiry <= policy['now'] * 1000 or record_expiry <= 0
                or record_expiry > policy['now'] * 1000
                or record.get('enable') is not False or stats.get('enable') is not False
                or (last_activity(stats) or 0) > policy['cutoff']):
            return None
        borrowers[identity] = client
    return borrowers


@regular_panel_operation
async def preview(settings, *, limit=15):
    now = int(time.time())
    policy = _policy(settings, now)
    rows = []
    after = 0
    # One admin click has a bounded network cost and never changes the panel.
    checked = 0
    for _ in range(10):
        batch, after = storage.candidates(**policy, after=after, limit=50)
        for snapshot in batch:
            checked += 1
            try:
                if await _check_panel(snapshot, policy) is not None:
                    rows.append(snapshot['user'])
            except Exception:
                pass
            if checked >= 50 or len(rows) >= limit:
                break
        if after is None or checked >= 50 or len(rows) >= limit:
            break
    return rows


@regular_panel_operation
async def _remove(user_id, policy, run_id):
    async with user_locks[user_id]:
        snapshot = get_user_deletion_snapshot(user_id)
        if not snapshot:
            return False
        remotes = await _check_panel(snapshot, policy)
        if remotes is None:
            return False
        reserved = begin_user_deletion(user_id, retention=policy,
                                       verified={_binding(key) for key in snapshot['keys']})
        if not reserved:
            return False
        from bot.services.subscription_composition import (
            list_key_subscription_reconcile_host_ids,
            schedule_subscription_host_reconciles,
        )
        hosts = set()
        for key in reserved['keys']:
            hosts.update(list_key_subscription_reconcile_host_ids(key_id=key['id'], include_self=False))
        for (_, email), client in remotes.items():
            if not await client.delete_client(email):
                raise RuntimeError('3x-ui не подтвердила удаление клиента')
        removed = finish_user_deletion(user_id, reserved, retention=policy, cleanup_run_id=run_id)
        if removed:
            hosts.difference_update(key['id'] for key in reserved['keys'])
            if hosts:
                schedule_subscription_host_reconciles(host_key_ids=tuple(sorted(hosts)))
        return removed


async def run_due():
    settings = storage.settings()
    if not settings['enabled']:
        return
    now = int(time.time())
    run_id = storage.begin_run(settings['interval'], now)
    if run_id is None:
        return
    policy = _policy(settings, now)
    after = 0
    try:
        while after is not None:
            batch, after = storage.candidates(**policy, after=after)
            for snapshot in batch:
                user_id = snapshot['user']['id']
                storage.record_progress(run_id, examined=1)
                try:
                    if not await _remove(user_id, policy, run_id):
                        storage.record_progress(run_id, deferred=1)
                except Exception as error:
                    logger.warning('Очистка аккаунта %s отложена (%s)', user_id, type(error).__name__)
                    storage.record_progress(run_id, deferred=1, errors=1)
    finally:
        storage.record_progress(run_id, done=True)
