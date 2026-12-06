"""Validate panel-controlled URLs before presenting them as Telegram links."""
from urllib.parse import urlsplit


def safe_subscription_url(value):
    if not isinstance(value, str) or len(value) > 8192 or '\\' in value or any(ord(char) < 33 or ord(char) == 127 for char in value):
        return None
    try:
        url = urlsplit(value)
        if url.scheme not in {'http', 'https'} or not url.hostname or url.username is not None or url.password is not None:
            return None
        url.port
    except ValueError:
        return None
    return value
