"""Load physical inbound choices and apply an administrator's fixed allowlist."""
import logging

from core.inbound_selection import parse_inbound_ids, same_inbound_scope
from database import requests as db
from bot.services.panel_sync_coordinator import panel_sync_coordinator, regular_panel_operation
from bot.services.panels.xui import XUIClient
from bot.utils.panel_email import is_managed_key

logger = logging.getLogger(__name__)


@regular_panel_operation
async def load_server_inbounds(server: dict):
    # A separate short-lived client must not replace the scoped shared adapter.
    client = XUIClient(dict(server, selected_inbound_ids=None))
    try:
        return await client.get_all_inbound_descriptors()
    finally:
        await client.close()


async def apply_server_inbound_selection(server_id: int, inbound_ids, *, expected: dict) -> dict:
    """Drain old operations before saving, invalidating and reconciling one scope."""
    selected = parse_inbound_ids(inbound_ids)
    if selected is None:
        raise ValueError('An explicit inbound selection is required')
    async with panel_sync_coordinator.try_manual() as acquired:
        if not acquired:
            return {'status': 'busy'}
        server = db.get_server_by_id(server_id)
        if server is None or not same_inbound_scope(server, expected):
            return {'status': 'changed'}
        descriptors = await load_server_inbounds(server)
        allowed = {item.id for item in descriptors if not item.ignored}
        if selected - allowed:
            return {'status': 'invalid', 'ids': sorted(selected - allowed)}
        if not db.set_server_inbound_selection(server_id, selected, expected=expected):
            return {'status': 'changed'}
        from bot.services.vpn_api import invalidate_client_cache
        await invalidate_client_cache(server_id)
        try:
            from bot.services.panel_sync import run_db_to_panel_sync
            keys = db.get_all_panel_sync_keys(server_id=server_id, include_inactive=True)
            # A manual selection also updates an inactive catalogue entry without
            # activating it in SQLite or making it available for new purchases.
            server_for_sync = dict(db.get_server_by_id(server_id), is_active=True)
            plan = await run_db_to_panel_sync(keys, [server_for_sync],
                                             apply=True, allowed_server_ids=[server_id])
            pending = any(report.error or report.stats.get('errors') for report in plan.reports)
            pending = pending or sum(report.checked for report in plan.reports) < sum(is_managed_key(key) for key in keys)
        except Exception:
            logger.exception('Inbound selection reconciliation deferred server_id=%s', server_id)
            pending = True
        return {'status': 'saved', 'sync_pending': bool(pending)}
