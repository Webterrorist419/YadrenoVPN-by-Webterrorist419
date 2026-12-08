"""Persist explicit inbound IDs without confusing an empty selection with all."""
import json


def parse_inbound_ids(value) -> frozenset[int] | None:
    """None preserves legacy scoping; every explicit collection is an allowlist."""
    if value is None:
        return None
    if isinstance(value, str):
        value = json.loads(value)
    if not isinstance(value, (list, tuple, set, frozenset)):
        raise ValueError('Selected inbound IDs must be an array')
    if any(type(item) is not int or not 0 < item <= 2**63 - 1 for item in value):
        raise ValueError('Inbound IDs must be positive SQLite integers')
    return frozenset(value)


def serialize_inbound_ids(value) -> str | None:
    ids = parse_inbound_ids(value)
    return None if ids is None else json.dumps(sorted(ids), separators=(',', ':'))


def same_inbound_scope(current: dict, expected: dict) -> bool:
    """A saved checkbox draft belongs to one physical panel and logical scope."""
    from core.panel_identity import physical_panel_key
    return (
        physical_panel_key(current) == physical_panel_key(expected)
        and current.get('inbound_group_id') == expected.get('inbound_group_id')
        and parse_inbound_ids(current.get('selected_inbound_ids'))
        == parse_inbound_ids(expected.get('selected_inbound_ids'))
    )
