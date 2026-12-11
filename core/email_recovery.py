"""Optional email recovery using this installation's authenticated SMTP relay."""
from __future__ import annotations

import asyncio
from dataclasses import dataclass
from email.message import EmailMessage
import logging
import re
import secrets
import smtplib
import ssl
import time

from core import auth
from core.results import CoreError
from database import requests as db
from localization import seed_text

logger = logging.getLogger(__name__)
_deliveries: set[asyncio.Task] = set()
_slots: asyncio.Semaphore | None = None


@dataclass(frozen=True)
class SMTP:
    host: str
    port: int
    sender: str
    mode: str
    username: str
    password: str


def normalize_email(value: str) -> str:
    if not isinstance(value, str) or len(value) > 254:
        raise CoreError('email_invalid')
    local, separator, domain = value.strip().rpartition('@')
    try:
        domain = domain.encode('idna').decode('ascii').lower()
    except UnicodeError:
        raise CoreError('email_invalid') from None
    if (not separator or not re.fullmatch(r"[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]{1,64}", local)
            or local.startswith('.') or local.endswith('.') or '..' in local
            or not re.fullmatch(r'[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+', domain)):
        raise CoreError('email_invalid')
    return local + '@' + domain


def configuration() -> SMTP | None:
    try:
        from database.connection import config
        host = str(getattr(config, 'RECOVERY_SMTP_HOST', '') or '').strip()
        if not host or any(char.isspace() for char in host):
            return None
        mode = getattr(config, 'RECOVERY_SMTP_TLS', 'starttls')
        port = int(getattr(config, 'RECOVERY_SMTP_PORT', 587))
        sender = normalize_email(getattr(config, 'RECOVERY_SMTP_FROM', ''))
        username = str(getattr(config, 'RECOVERY_SMTP_USERNAME', '') or '')
        password = str(getattr(config, 'RECOVERY_SMTP_PASSWORD', '') or '')
        if mode not in {'starttls', 'implicit'} or not 1 <= port <= 65535 or bool(username) != bool(password):
            return None
        return SMTP(host, port, sender, mode, username, password)
    except (ValueError, TypeError, CoreError):
        return None


def is_available() -> bool:
    return db.get_setting('web_recovery_email_enabled', '0') == '1' and configuration() is not None


def _send(settings: SMTP, message: EmailMessage):
    tls = ssl.create_default_context()
    connection = (smtplib.SMTP_SSL(settings.host, settings.port, timeout=8, context=tls)
                  if settings.mode == 'implicit' else smtplib.SMTP(settings.host, settings.port, timeout=8))
    with connection as relay:
        if settings.mode == 'starttls':
            relay.starttls(context=tls)
        if settings.username:
            relay.login(settings.username, settings.password)
        relay.send_message(message)


def _queue(settings: SMTP, *, email, code, public_link, language):
    global _slots
    if len(_deliveries) >= 16:
        return
    if not _deliveries:
        _slots = asyncio.Semaphore(2)
    message = EmailMessage()
    message['From'], message['To'] = settings.sender, email
    message['Subject'] = seed_text('recovery_email.subject', language)
    message.set_content(seed_text('recovery_email.body', language).format(link=public_link, code=code))

    async def deliver():
        async with _slots:
            try:
                await asyncio.to_thread(_send, settings, message)
            except Exception as error:
                logger.warning('Письмо для восстановления не отправлено (%s)', type(error).__name__)

    task = asyncio.create_task(deliver())
    _deliveries.add(task)
    task.add_done_callback(_deliveries.discard)


def _available_context(origin):
    from web_api.settings import normalize_public_origin
    settings = configuration()
    if not settings or db.get_setting('web_recovery_email_enabled', '0') != '1':
        raise CoreError('recovery_unavailable')
    return settings, normalize_public_origin(origin)


def _issue(settings, origin, credentials, email, purpose, session_hash=None):
    token_id, code = secrets.token_urlsafe(16), auth.new_recovery_code()
    now = int(time.time())
    db.issue_email_token(user_id=credentials['user_id'], expected_version=credentials['version'],
                         token_id=token_id, token_hash=auth.secret_hash(code), email=email, purpose=purpose,
                         now=now, expires_at=now + 1800, session_hash=session_hash)
    # Only the public lookup ID goes into the URL. The proof is entered separately.
    page = 'verify-email' if purpose == 'verify' else 'reset-email'
    _queue(settings, email=email, code=code, public_link=f'{origin}/#{page}/{token_id}',
           language=db.get_installation_language())


async def start_binding(*, session, password, email, ip, origin):
    settings, origin = _available_context(origin)
    auth._limit('email-bind', ip, str(session['user_id']))
    email = normalize_email(email)
    credentials = await auth.require_current_password(session, password, ip)
    _issue(settings, origin, credentials, email, 'verify', session['token_hash'])


def start_reset(*, login, ip, origin):
    settings, origin = _available_context(origin)
    auth._limit('email-reset', ip, login)
    try:
        credentials = db.get_login_credentials(auth.normalize_login(login))
        if auth._eligible(credentials) and credentials['recovery_email']:
            _issue(settings, origin, credentials, credentials['recovery_email'], 'reset')
    except CoreError:
        # A request never reports account existence or a bound address.
        pass


def verify(*, token_id, code, ip):
    auth._limit('email-verify', ip, token_id)
    db.consume_email_verification(token_id=token_id, token_hash=auth.recovery_digest(code), now=int(time.time()))


async def remove(*, session, password, ip):
    credentials = await auth.require_current_password(session, password, ip)
    db.remove_recovery_email(user_id=session['user_id'], expected_version=credentials['version'],
                             session_hash=session['token_hash'], now=int(time.time()))
