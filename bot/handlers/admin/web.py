"""Daily web controls without domain, proxy, certificate or installer changes."""

from localization import text as _tr
from aiogram import F, Router
from bot.keyboards.admin_web import web_settings_kb
from bot.utils.admin import is_admin
from bot.utils.text import escape_html, safe_edit_or_send
from core.administration import web_diagnostics

router = Router()


async def _allowed(callback):
    if is_admin(callback.from_user.id):
        return True
    await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
    return False


async def _screen(callback, state):
    await state.clear()
    result = web_diagnostics(getattr(callback.bot, 'runtime_application', None))
    origin = escape_html(result['public_origin']) if result['configured'] else _tr('web.screen.1')
    recovery = result['recovery_email']
    recovery_status = 'включено' if recovery['available'] else 'выключено'
    smtp_status = 'настроен' if recovery['configured'] else 'нужны параметры RECOVERY_SMTP в config.py'
    publication = result['ui']
    ui = {'not_published': _tr('web.screen.5'), 'unavailable': _tr('web.screen.6')}.get(publication['state'])
    if ui is None:
        ui = '<code>' + escape_html(publication['build_id'][:12]) + _tr('web.screen.7') + escape_html(publication['customization_version']) + '</code>'
    web_status = 'включён' if result['enabled'] else 'выключен'
    telegram_status = 'включён' if result['telegram_login']['enabled'] else 'выключен'
    text = (f'<b>Сайт и мини-приложение</b>\n\nАдрес: {origin}\nСайт: {web_status}\n'
            f'Интерфейс: {ui}\nВосстановление по почте: {recovery_status}\nSMTP: {smtp_status}\n'
            f'Вход через Telegram на сайте: {telegram_status}')
    if result['error'] == 'web_setup_recovery_failed':
        text += _tr('web.screen.9')
    elif result['error']:
        text += _tr('web.screen.10')
    if publication.get('warning'):
        text += _tr('web.screen.11')
    release = result.get('ui_release')
    if release and release.get('rebuild_required'):
        text += (_tr('web.screen.12'))
    private = getattr(getattr(callback.message, 'chat', None), 'type', None) == 'private'
    supported = private and not getattr(callback.message, 'business_connection_id', None)
    await safe_edit_or_send(callback.message, text, reply_markup=web_settings_kb(result, mini_app_supported=supported))


@router.callback_query(F.data == 'admin_web')
async def show_web(callback, state):
    if await _allowed(callback):
        await _screen(callback, state)
        await callback.answer()


@router.callback_query(F.data.startswith('admin_web_set:'))
async def switch_web(callback, state):
    if not await _allowed(callback):
        return
    try:
        application = getattr(callback.bot, 'runtime_application', None)
        if application is None or callback.data.rsplit(':', 1)[1] not in ('0', '1'):
            raise ValueError()
        await application.set_web_enabled(callback.data.endswith(':1'))
    except Exception:
        await callback.answer(_tr('web.switch_web.1'), show_alert=True)
        return
    await _screen(callback, state)
    await callback.answer(_tr('web.switch_web.2'))


@router.callback_query(F.data.startswith('admin_web_telegram:'))
async def switch_telegram_login(callback, state):
    if not await _allowed(callback):
        return
    value = callback.data.rsplit(':', 1)[-1]
    if value not in ('0', '1'):
        await callback.answer()
        return
    from database.requests import set_setting
    set_setting('web_telegram_login_enabled', value)
    await _screen(callback, state)
    await callback.answer(_tr('web.switch_web.2'))


@router.callback_query(F.data.in_({'admin_web_recovery:0', 'admin_web_recovery:1'}))
async def switch_email_recovery(callback, state):
    if not await _allowed(callback):
        return
    from core.email_recovery import configuration
    from database.connection import get_db
    enable = callback.data.endswith(':1')
    if enable and configuration() is None:
        await callback.answer('Сначала укажите параметры SMTP в config.py и перезапустите бота.', show_alert=True)
        return
    with get_db() as conn:
        conn.execute("""INSERT INTO settings(key,value) VALUES ('web_recovery_email_enabled',?)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value""", (str(int(enable)),))
        if not enable:
            conn.execute('DELETE FROM account_email_tokens')
    await _screen(callback, state)
    await callback.answer('Настройка сохранена.')
