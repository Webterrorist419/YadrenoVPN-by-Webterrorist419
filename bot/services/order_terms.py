"""Use persisted terms for new orders and unchanged live-tariff semantics for old ones."""
from database import requests as db


def order_tariff(order_id: str, tariff_id: int | None):
    terms = db.get_payment_order_terms(order_id)
    if terms is not None:
        return dict(terms['tariff']) if tariff_id else None
    return db.get_tariff_by_id(tariff_id) if tariff_id else None


def key_servers(key: dict):
    """Keep purchased group membership while preserving the legacy selector."""
    from bot.utils.groups import get_servers_for_key
    entitlement = db.get_key_entitlement(key['id'])
    if entitlement and db.get_groups_count() > 1:
        servers = db.get_active_servers_by_group(int(entitlement['tariff'].get('group_id') or 1))
    else:
        servers = get_servers_for_key(key['tariff_id'])
    if key.get('first_use_duration_ms'):
        from core.tariff_terms import is_compatible_server
        servers = [server for server in servers if is_compatible_server(server)]
    return db.filter_available_servers(servers, user_id=key.get('user_id'))
