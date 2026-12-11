"""Administrative web switches; system installation stays in the installer."""

from localization import text as _tr
from aiogram.types import InlineKeyboardButton, WebAppInfo
from aiogram.utils.keyboard import InlineKeyboardBuilder
from bot.keyboards.admin_misc import back_button, home_button, state_pair_buttons


def web_settings_kb(state, *, mini_app_supported=True):
    builder = InlineKeyboardBuilder()
    email = state.get('recovery_email', {})
    builder.row(InlineKeyboardButton(text='Выключить восстановление по почте' if email.get('enabled')
        else 'Включить восстановление по почте', callback_data='admin_web_recovery:' + ('0' if email.get('enabled') else '1')))
    builder.row(*state_pair_buttons(state.get('telegram_login', {}).get('enabled', False),
        _tr('admin_web.web_settings_kb.1'), 'admin_web_telegram:1', _tr('admin_web.web_settings_kb.2'), 'admin_web_telegram:0'))
    if state['configured']:
        builder.row(*state_pair_buttons(state['enabled'], _tr('admin_web.web_settings_kb.3'), 'admin_web_set:1', _tr('admin_web.web_settings_kb.4'), 'admin_web_set:0'))
    if state['configured'] and state['enabled'] and mini_app_supported:
        builder.row(InlineKeyboardButton(text=_tr('admin_web.web_settings_kb.5'), web_app=WebAppInfo(url=state['public_origin'])))
    builder.row(back_button('admin_bot_settings'), home_button())
    return builder.as_markup()
