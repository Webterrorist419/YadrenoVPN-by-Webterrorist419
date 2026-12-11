"""Channel-independent credentials and browser sessions for existing accounts."""
from __future__ import annotations

import hashlib
import hmac
import re
import secrets
import time

import phonenumbers

from core.context import AccountContext
from core.passwords import hash_password, verify_password
from core.results import CoreError
from database import requests as db
from runtime.readiness import require_active

SESSION_SECONDS = 7 * 86400


def secret_hash(secret: str) -> str:
    return hashlib.sha256(secret.encode()).hexdigest()


def normalize_phone(value: str) -> str:
    try:
        if not isinstance(value, str) or len(value) > 64 or not value.strip().startswith('+'):
            raise ValueError()
        number = phonenumbers.parse(value.strip(), None)
        if number.extension or not phonenumbers.is_valid_number(number):
            raise ValueError()
        return phonenumbers.format_number(number, phonenumbers.PhoneNumberFormat.E164)
    except (ValueError, phonenumbers.NumberParseException):
        raise CoreError('phone_invalid', details={'format': 'E.164'}) from None


def _limit(kind: str, ip: str, identity: str | None = None, *, now: int | None = None):
    now = int(time.time()) if now is None else now
    per_ip, account, window = (5, 5, 600) if kind in {'register', 'email-reset', 'email-bind'} else (24, 8, 300)
    buckets = [(kind + ':ip:' + secret_hash(ip), per_ip, window), (kind + ':global', 240, 60)]
    if identity:
        buckets.append((kind + ':account:' + secret_hash(identity.lower()), account, window))
    if not db.consume_auth_limits(buckets, now):
        raise CoreError('rate_limited', retryable=True)


def normalize_login(value: str) -> str:
    if not isinstance(value, str) or re.fullmatch(r'[A-Za-z0-9_-]{3,32}', value) is None:
        raise CoreError('login_invalid')
    return value.lower()


def validate_terms(accepted: bool) -> None:
    if accepted is not True:
        raise CoreError('terms_required')


def new_recovery_code() -> str:
    return secrets.token_urlsafe(24)


def recovery_digest(code: str) -> str:
    if not isinstance(code, str) or re.fullmatch(r'[A-Za-z0-9_-]{32}', code.strip()) is None:
        raise CoreError('authentication_failed')
    return secret_hash(code.strip())


def _eligible(credentials):
    return credentials and not any(credentials[name] for name in ('is_banned', 'deletion_pending', 'merged_into_user_id'))


def public_auth_settings() -> dict:
    from core.email_recovery import is_available
    from core.telegram_web_auth import login_settings
    return {'telegram_login_available': login_settings()['available'],
            'email_recovery_available': is_available(),
            'password_recovery_available': True}


def create_session(user_id: int, source: str, version: int, *, now: int | None = None,
                   authentication_method: str | None = None) -> dict:
    require_active()
    now = int(time.time()) if now is None else now
    token, csrf = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
    user = db.create_account_session(user_id=user_id, source=source, expected_version=version,
                                     token_hash=secret_hash(token), csrf_hash=secret_hash(csrf),
                                     now=now, expires_at=now + SESSION_SECONDS,
                                     authentication_method=authentication_method or ('telegram' if source == 'mini_app' else 'password'))
    return {'token': token, 'csrf': csrf, 'expires_at': now + SESSION_SECONDS,
            'account_id': user['id'], 'telegram_id': user['telegram_id'], 'source': source}


def authenticate_session(token: str | None, *, now: int | None = None) -> dict:
    if not isinstance(token, str) or not 32 <= len(token) <= 128:
        raise CoreError('authentication_required')
    session = db.get_account_session(secret_hash(token), int(time.time()) if now is None else now)
    if session is None:
        raise CoreError('authentication_required')
    return session


def session_context(session: dict) -> AccountContext:
    return AccountContext(account_id=session['user_id'], telegram_id=session['telegram_id'],
                          source=session['source'])


def verify_csrf(session: dict, csrf: str | None) -> None:
    if not isinstance(csrf, str) or len(csrf) > 128 or not hmac.compare_digest(session['csrf_hash'], secret_hash(csrf)):
        raise CoreError('csrf_failed')


async def register(*, login: str, password: str, confirm_password: str,
                   accept_terms: bool, ip: str, referral_code: str | None = None) -> dict:
    require_active()
    _limit('register', ip, login)
    login = normalize_login(login)
    validate_terms(accept_terms)
    if password != confirm_password:
        raise CoreError('password_mismatch')
    if referral_code is not None and (not isinstance(referral_code, str) or not 1 <= len(referral_code) <= 128
                                      or not referral_code.isascii() or not referral_code.isalnum()):
        raise CoreError('invalid_request', details={'field': 'referral_code'})
    encoded = await hash_password(password)
    code = new_recovery_code()
    user_id = db.register_login(login=login, password_hash=encoded, recovery_hash=secret_hash(code),
                                now=int(time.time()), referral_code=referral_code)
    if db.get_user_referrer(user_id):
        from runtime.delivery import notify_new_referral
        notify_new_referral(user_id)
    return {**create_session(user_id, 'site', 1), 'recovery_code': code}


async def login(*, login: str, password: str, ip: str) -> dict:
    require_active()
    _limit('login', ip, login)
    try:
        credentials = db.get_login_credentials(normalize_login(login))
    except CoreError:
        credentials = None
    valid = await verify_password(credentials['password_hash'] if credentials else None, password)
    if not valid or not _eligible(credentials):
        raise CoreError('authentication_failed')
    return create_session(credentials['user_id'], 'site', credentials['version'])


async def claim_legacy(*, phone: str, current_password: str, login: str, password: str,
                       accept_terms: bool, ip: str) -> dict:
    """One-time proof for accounts registered before login names existed."""
    require_active()
    _limit('legacy-claim', ip, phone)
    try:
        previous = db.get_legacy_credentials(normalize_phone(phone))
    except CoreError:
        previous = None
    valid = await verify_password(previous['password_hash'] if previous else None, current_password)
    if not valid or not _eligible(previous):
        raise CoreError('authentication_failed')
    validate_terms(accept_terms)
    return await _write_login(previous=previous, user_id=previous['user_id'], source='site',
                              login=login, password=password, legacy=True)


def telegram_login(*, init_data: str, bot_token: str, ip: str) -> dict:
    require_active()
    _limit('telegram', ip)
    from core.telegram_auth import validate_init_data
    actor = validate_init_data(init_data, bot_token, now=int(time.time()))
    user, is_new = db.get_or_create_user(actor['id'], actor.get('username'), actor.get('first_name'), actor.get('last_name'))
    from urllib.parse import parse_qsl
    from bot.services.referral_attribution import attribute_start_referral
    if attribute_start_referral(user, is_new=is_new, args=dict(parse_qsl(init_data)).get('start_param')):
        from runtime.delivery import notify_new_referral
        notify_new_referral(user['id'])
    credentials = db.get_account_credentials(user['id'])
    return create_session(user['id'], 'mini_app', credentials['version'] if credentials else 0)


def logout(session: dict) -> None:
    require_active()
    db.revoke_account_session(session['token_hash'], int(time.time()))


async def _write_login(*, previous, user_id, source, login, password, **options):
    login = normalize_login(login)
    encoded = await hash_password(password)
    code = new_recovery_code()
    version = db.write_login(user_id=user_id, expected_version=previous['version'] if previous else 0,
                            login=login, password_hash=encoded, recovery_hash=secret_hash(code),
                            now=int(time.time()), **options)
    return {**create_session(user_id, source, version, authentication_method='password'), 'recovery_code': code}


async def set_credentials(*, session: dict, login: str, password: str, accept_terms: bool,
                          ip: str, current_password: str | None = None, with_telegram: bool = False) -> dict:
    require_active()
    _limit('credentials', ip, str(session['user_id']))
    user_id = session['user_id']
    previous = db.get_account_credentials(user_id)
    if not previous or not previous['login']:
        validate_terms(accept_terms)
    if previous and previous['login'] and with_telegram:
        raise CoreError('authentication_failed')
    if previous and not with_telegram and not await verify_password(previous['password_hash'], current_password):
        raise CoreError('authentication_failed')
    return await _write_login(
        previous=previous, user_id=user_id, source=session['source'], login=login, password=password,
        session_hash=session['token_hash'], require_telegram=previous is None or with_telegram,
    )


async def require_current_password(session: dict, password: str, ip: str) -> dict:
    require_active()
    _limit('reauthenticate', ip, str(session['user_id']))
    previous = db.get_account_credentials(session['user_id'])
    if not await verify_password(previous['password_hash'] if previous else None, password) or not previous['login']:
        raise CoreError('authentication_failed')
    return previous


async def rotate_code(*, session: dict, password: str, ip: str) -> str:
    previous = await require_current_password(session, password, ip)
    code = new_recovery_code()
    db.rotate_recovery(user_id=session['user_id'], expected_version=previous['version'],
                       session_hash=session['token_hash'], recovery_hash=secret_hash(code), now=int(time.time()))
    return code


async def reset_password(*, password: str, ip: str, login: str | None = None,
                         code: str | None = None, email_id: str | None = None, session: dict | None = None) -> str:
    require_active()
    _limit('reset', ip, login or email_id or (str(session['user_id']) if session else None))
    proof = recovery_digest(code) if session is None else None
    previous = None
    if session:
        if session['authentication_method'] != 'telegram' or not session['telegram_id'] or session['authenticated_at'] < time.time() - 300:
            raise CoreError('reauthentication_required')
        previous = db.get_account_credentials(session['user_id'])
    elif not email_id:
        try:
            previous = db.get_login_credentials(normalize_login(login))
        except CoreError:
            pass
    encoded = await hash_password(password)
    if not previous and not email_id:
        raise CoreError('authentication_failed')
    new_code = new_recovery_code()
    db.reset_login_password(
        user_id=previous['user_id'] if previous else None,
        expected_version=previous['version'] if previous else None,
        password_hash=encoded, recovery_hash=secret_hash(new_code), now=int(time.time()),
        old_recovery_hash=proof if not email_id else None, token_id=email_id, token_hash=proof,
        telegram_session=session['token_hash'] if session else None,
    )
    return new_code
