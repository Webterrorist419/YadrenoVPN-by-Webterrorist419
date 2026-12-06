"""Hold admission across panel I/O and the durable binding write."""
from functools import wraps

from database.db_server_capacity import reserve_server_slot, release_server_slot


def capacity_guard(function):
    @wraps(function)
    async def guarded(first, *args, **kwargs):
        if hasattr(first, 'internal_user_id'):
            server_id, user_id, token = first.server_id, first.internal_user_id, f'key:{first.key_id}'
        else:
            operation = args[0]
            if (operation['request'].get('progress') or {}).get('phase') in {'switched', 'completed'}:
                return await function(first, *args, **kwargs)
            server_id, user_id = operation['request']['inputs']['server_id'], first.account_id
            token = 'operation:' + operation['id']
        reserve_server_slot(server_id, user_id, token)
        # If a process or panel request fails, retain admission until a retry
        # reconciles the candidate. Never silently give a half-created slot away.
        result = await function(first, *args, **kwargs)
        release_server_slot(server_id, token)
        return result
    return guarded
