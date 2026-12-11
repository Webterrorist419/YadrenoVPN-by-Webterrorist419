"""Russian controls for automatic account cleanup."""
from datetime import datetime, timezone

from aiogram import F, Router
from aiogram.fsm.state import State, StatesGroup
from aiogram.types import InlineKeyboardButton
from aiogram.utils.keyboard import InlineKeyboardBuilder

from bot.keyboards.admin_misc import back_button, home_button
from bot.services import account_retention
from bot.utils.admin import is_admin
from bot.utils.text import safe_edit_or_send
from database import db_account_retention as storage
from database.requests import set_setting

router = Router()


class CleanupInput(StatesGroup):
    number = State()


def _button(text, action):
    return InlineKeyboardButton(text=text, callback_data='admin_cleanup:' + action)


async def _show(message):
    values = storage.settings()
    total, _ = storage.journal()
    status = 'Включена' if values['enabled'] else 'Выключена'
    keyboard = InlineKeyboardBuilder()
    keyboard.row(_button('Выключить' if values['enabled'] else 'Включить', 'toggle'))
    keyboard.row(_button(f"Бездействие · {values['days']} суток", 'days'),
                 _button(f"Интервал · {values['interval']} суток", 'interval'))
    keyboard.row(_button('Предварительный просмотр', 'preview'), _button('Журнал', 'journal'))
    keyboard.row(back_button('admin_bot_settings'), home_button())
    await safe_edit_or_send(message, f'<b>Очистка неактивных аккаунтов</b>\n\n{status}\n'
                                    f'Удалено всего: {total}\n'
                                    'Аккаунты с балансом, действующими подписками и незавершёнными платежами защищены.',
                           reply_markup=keyboard.as_markup())


@router.callback_query(F.data.startswith('admin_cleanup:'))
async def controls(callback, state):
    if not is_admin(callback.from_user.id):
        await callback.answer('Нет доступа.', show_alert=True)
        return
    await state.clear()
    action = callback.data.split(':', 1)[1]
    if action == 'toggle':
        set_setting('account_cleanup_enabled', '0' if storage.settings()['enabled'] else '1')
    if action in {'open', 'toggle'}:
        await callback.answer()
        await _show(callback.message)
    elif action in {'days', 'interval'}:
        await state.set_state(CleanupInput.number)
        await state.update_data(cleanup_field=action)
        await callback.answer()
        await safe_edit_or_send(callback.message, 'Введите число суток от 1 до 3650.',
                               reply_markup=InlineKeyboardBuilder().row(back_button('admin_cleanup:open')).as_markup())
    elif action in {'preview', 'journal'}:
        await callback.answer()
        if action == 'preview':
            rows = await account_retention.preview(storage.settings())
            text = '<b>Подходящие аккаунты</b>\n\n'
            text += '\n'.join(f"Аккаунт #{row['id']}" for row in rows) or 'Подходящие аккаунты в проверенной выборке не найдены.'
            text += '\n\nПоказано до 15 результатов. Перед удалением условия проверяются снова.'
        else:
            total, rows = storage.journal()
            text = f'<b>Журнал очистки</b>\nУдалено всего: {total}\n\n'
            lines = []
            for row in rows:
                date = datetime.fromtimestamp(row['started_at'], timezone.utc).strftime('%d.%m.%Y %H:%M')
                status = 'завершено' if row['finished_at'] else 'не завершено'
                lines.append(f"{date} UTC · {status}\nПроверено: {row['examined']}, удалено: {row['removed']}, "
                             f"отложено: {row['deferred']}, ошибок: {row['errors']}")
            text += '\n\n'.join(lines) or 'Проверок пока не было.'
        await safe_edit_or_send(callback.message, text,
                               reply_markup=InlineKeyboardBuilder().row(back_button('admin_cleanup:open')).as_markup())


@router.message(CleanupInput.number, F.text)
async def save_number(message, state):
    if not is_admin(message.from_user.id):
        return
    field = (await state.get_data()).get('cleanup_field')
    value = message.text.strip()
    if field not in {'days', 'interval'} or not value.isascii() or not value.isdecimal() or not 1 <= int(value) <= 3650:
        await message.answer('Введите число суток от 1 до 3650.')
        return
    set_setting('account_cleanup_' + field, value)
    await state.clear()
    await message.answer('Настройка сохранена.')
    await _show(message)
