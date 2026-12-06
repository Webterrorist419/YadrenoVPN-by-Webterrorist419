"""Administrator account creation and retryable removal of managed VPN clients."""
from __future__ import annotations

import logging

from bot.services.panel_sync_coordinator import regular_panel_operation
from bot.services.user_locks import user_locks
from bot.services.vpn_api import get_client
from bot.utils.admin import is_admin
from bot.utils.panel_email import is_managed_key
from database import requests as db

logger = logging.getLogger(__name__)


class UserAdministrationError(Exception):
    pass


def add_user_as_admin(telegram_id: int, *, admin_telegram_id: int,
                      username=None, first_name=None, last_name=None):
    if not is_admin(admin_telegram_id):
        raise UserAdministrationError('forbidden')
    if isinstance(telegram_id, bool) or not isinstance(telegram_id, int) or not 0 < telegram_id < 2 ** 52:
        raise UserAdministrationError('invalid_telegram_id')
    existing = db.get_user_by_telegram_id(telegram_id)
    if existing is not None:
        return existing, False
    user, created = db.get_or_create_user(telegram_id, username, first_name, last_name)
    return db.get_user_by_id(user['id']), created


@regular_panel_operation
async def delete_account_as_admin(user_id: int, *, admin_telegram_id: int) -> bool:
    if not is_admin(admin_telegram_id):
        raise UserAdministrationError('forbidden')
    async with user_locks[int(user_id)]:
        snapshot = db.get_user_deletion_snapshot(user_id)
        if snapshot is None:
            return False
        if any(is_admin(user.get('telegram_id')) for user in snapshot['accounts']):
            raise UserAdministrationError('admin_protected')
        for key in snapshot['keys']:
            db.assert_key_mutation_ready(key['id'])
        snapshot = db.begin_user_deletion(user_id)
        if snapshot is None:
            return False
        from bot.services.subscription_composition import (
            list_key_subscription_reconcile_host_ids, schedule_subscription_host_reconciles,
        )
        host_ids = set()
        failed = False
        cleaned = set()
        for key in snapshot['keys']:
            host_ids.update(list_key_subscription_reconcile_host_ids(key_id=key['id'], include_self=False))
            if not key.get('server_id') or not is_managed_key(key):
                continue
            binding = (key['server_id'], key['panel_email'])
            if binding in cleaned:
                continue
            try:
                client = await get_client(key['server_id'])
                if not await client.delete_client(key['panel_email']):
                    failed = True
                else:
                    cleaned.add(binding)
            except Exception:
                logger.exception('Account deletion panel cleanup failed user=%s key=%s', user_id, key['id'])
                failed = True
        if failed:
            raise UserAdministrationError('panel_cleanup_pending')
        if not db.finish_user_deletion(user_id, snapshot):
            return False
        host_ids.difference_update(key['id'] for key in snapshot['keys'])
        if host_ids:
            try:
                schedule_subscription_host_reconciles(host_key_ids=tuple(sorted(host_ids)))
            except Exception:
                logger.exception('Could not schedule subscription cleanup after user deletion user=%s', user_id)
        return True
