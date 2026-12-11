"""Administrator inputs and localized presentation of purchased time."""
import re

from core.tariff_terms import UNIT_MS, duration
from localization import language, seed_text


def parse_admin_duration(text):
    match = re.fullmatch(r'([0-9]{1,5})(?:\s*(ч|д|мес\.?))?', str(text).strip().lower())
    if not match:
        raise ValueError('Введите срок, например 3 ч, 7 д или 2 мес.')
    value = int(match[1])
    unit = {None: 'day', 'ч': 'hour', 'д': 'day', 'мес': 'month', 'мес.': 'month'}[match[2]]
    if (value == 0 and unit != 'day') or value * UNIT_MS[unit] > 99999 * UNIT_MS['day']:
        raise ValueError('Недопустимый срок тарифа')
    return value, unit, 'first_use' if unit == 'hour' else 'immediate'


def valid_admin_duration(value):
    try:
        parse_admin_duration(value)
    except ValueError:
        return False
    return True


def admin_duration(value, unit='day'):
    if isinstance(value, (tuple, list)):
        value, unit = value[:2]
    return f"{value} " + {'hour': 'ч', 'day': 'дн.', 'month': 'мес.'}[unit] if value else 'Без ограничения'


def tariff_duration_text(tariff):
    value, unit = duration(tariff)
    from bot.utils.user_ui_texts import render_duration_days
    if unit == 'day':
        return render_duration_days(value)
    return seed_text('terms.' + ('hourShort' if unit == 'hour' else 'monthShort'), language()).format(count=value)


def delayed_status(status):
    from bot.utils.user_ui_texts import render_ui_text
    if status in ('awaiting_first_use', 'state_unavailable'):
        key = 'awaitingFirstUse' if status == 'awaiting_first_use' else 'stateUnavailable'
        return seed_text('terms.' + key, language())
    if status == 'disabled':
        return seed_text('terms.disabled', language())
    return render_ui_text('key.status.' + status) if status else None
