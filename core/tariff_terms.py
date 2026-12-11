"""Commercial duration and read-only interpretation of the panel's activation state."""
from datetime import datetime, timezone
import time

UNIT_MS = {'hour': 3_600_000, 'day': 86_400_000, 'month': 30 * 86_400_000}
FIRST_USE_PANEL_VERSION = (3, 5, 0)
CACHE_SECONDS = 360


def duration(tariff):
    if not tariff:
        return 0, 'day'
    value = tariff.get('duration_value')
    return (int(tariff.get('duration_days') or 0), 'day') if value is None else (int(value), tariff['duration_unit'])


def first_use_ms(tariff):
    value, unit = duration(tariff)
    if value > 0 and (unit == 'hour' or tariff.get('activation_mode') == 'first_use'):
        return value * UNIT_MS[unit]
    return None


def is_compatible_server(server):
    from bot.utils.panel_version import panel_version_at_least
    return panel_version_at_least(server.get('panel_version'), FIRST_USE_PANEL_VERSION)


def panel_state(key, *, now=None):
    """Only UI interpretation. Never write panel state based on this projection."""
    if not key.get('first_use_duration_ms'):
        return None
    if not key.get('server_id'):
        return 'awaiting_first_use'
    now = time.time() if now is None else now
    checked, expiry, enabled = (key.get(field) for field in
        ('panel_term_checked_at', 'panel_term_expiry_ms', 'panel_term_enabled'))
    if checked is None or now - checked > CACHE_SECONDS or not expiry or enabled is None:
        return 'state_unavailable'
    if 0 < expiry <= now * 1000:
        return 'expired'
    if not enabled:
        return 'disabled'
    return 'awaiting_first_use' if expiry < 0 else 'active'


def panel_deadline(expiry_ms):
    return (datetime.fromtimestamp(expiry_ms / 1000, tz=timezone.utc).isoformat(timespec='milliseconds')
            if expiry_ms and expiry_ms > 0 else None)
