"""Administrator dialogs for creating and deleting bot accounts."""
from __future__ import annotations

import logging

from aiogram import F, Router
from aiogram.fsm.context import FSMContext
from aiogram.types import CallbackQuery, Message, InlineKeyboardButton
from aiogram.utils.keyboard import InlineKeyboardBuilder

from bot.keyboards.admin import back_and_home_kb
from bot.keyboards.admin_users import user_delete_confirm_kb
from bot.services.user_administration import (
    UserAdministrationError, add_user_as_admin, delete_account_as_admin,
)
from bot.states.admin_states import AdminStates
from bot.utils.admin import is_admin
from bot.utils.admin_accounts import account_selector, selected_user
from bot.utils.text import escape_html, safe_edit_or_send
from database import requests as db

router = Router()
logger = logging.getLogger(__name__)


async def _show_account(message, state, user, notice='', *, force_new=False):
    from bot.handlers.admin.users_manage import _format_user_card
    await state.set_state(AdminStates.user_view)
    await state.update_data(current_user_id=user['id'], current_user_telegram_id=user['telegram_id'],
                            current_user_selector=account_selector(user))
    text, keyboard = _format_user_card(user)
    await safe_edit_or_send(message, (notice + '\n\n' if notice else '') + text,
                            reply_markup=keyboard, force_new=force_new)


@router.callback_query(F.data == 'admin_users_add')
async def start_add_user(callback: CallbackQuery, state: FSMContext):
    if not is_admin(callback.from_user.id):
        await callback.answer('Нет доступа.', show_alert=True)
        return
    await state.set_state(AdminStates.add_user_id)
    await state.update_data(pending_new_user=None)
    await safe_edit_or_send(callback.message,
        '➕ <b>Добавление пользователя</b>\n\nВведите числовой Telegram ID '
        'или отправьте контакт пользователя с Telegram ID.',
        reply_markup=back_and_home_kb('admin_users'))
    await callback.answer()


@router.message(AdminStates.add_user_id, (F.text & ~F.text.startswith('/')) | F.contact | F.users_shared)
async def receive_new_user(message: Message, state: FSMContext):
    if not is_admin(message.from_user.id):
        return
    contact = message.contact
    shared = message.users_shared
    if contact is not None:
        person = {'telegram_id': contact.user_id, 'first_name': contact.first_name,
                  'last_name': contact.last_name}
    elif shared is not None and shared.users:
        user = shared.users[0]
        person = {'telegram_id': user.user_id, 'username': user.username,
                  'first_name': user.first_name, 'last_name': user.last_name}
    else:
        text = (message.text or '').strip()
        person = {'telegram_id': int(text) if text.isdecimal() and len(text) <= 16 else None}
    telegram_id = person['telegram_id']
    if isinstance(telegram_id, bool) or not isinstance(telegram_id, int) or not 0 < telegram_id < 2 ** 52:
        await safe_edit_or_send(message, 'Введите корректный положительный Telegram ID числом.',
            reply_markup=back_and_home_kb('admin_users'), force_new=True)
        return
    existing = db.get_user_by_telegram_id(telegram_id)
    if existing is not None:
        await _show_account(message, state, existing, 'Этот пользователь уже есть в базе.', force_new=True)
        return
    await state.set_state(AdminStates.add_user_confirm)
    await state.update_data(pending_new_user=person)
    builder = InlineKeyboardBuilder()
    builder.row(InlineKeyboardButton(text='➕ Добавить пользователя', callback_data='admin_user_create_confirm'))
    builder.row(InlineKeyboardButton(text='Отмена', callback_data='admin_users'))
    name = ' '.join(str(person.get(field) or '') for field in ('first_name', 'last_name')).strip()
    await safe_edit_or_send(message,
        f'Добавить пользователя с Telegram ID <code>{telegram_id}</code>?'
        + (f'\nИмя: {escape_html(name)}' if name else ''),
        reply_markup=builder.as_markup(), force_new=True)


@router.callback_query(F.data == 'admin_user_create_confirm')
async def confirm_add_user(callback: CallbackQuery, state: FSMContext):
    if not is_admin(callback.from_user.id):
        await callback.answer('Нет доступа.', show_alert=True)
        return
    data = await state.get_data()
    person = data.get('pending_new_user')
    if await state.get_state() != AdminStates.add_user_confirm.state or not person:
        await callback.answer('Подтверждение устарело. Начните добавление заново.', show_alert=True)
        return
    user, created = add_user_as_admin(**person, admin_telegram_id=callback.from_user.id)
    await state.update_data(pending_new_user=None)
    await _show_account(callback.message, state, user,
        '✅ Пользователь добавлен в базу бота.' if created else 'Этот пользователь уже есть в базе.')
    await callback.answer()


@router.callback_query(F.data.startswith('admin_user_delete:'))
async def request_user_deletion(callback: CallbackQuery, state: FSMContext):
    if not is_admin(callback.from_user.id):
        await callback.answer('Нет доступа.', show_alert=True)
        return
    user = selected_user(callback.data.split(':', 1)[1])
    snapshot = db.get_user_deletion_snapshot(user['id']) if user else None
    if snapshot is None:
        await callback.answer('Пользователь не найден.', show_alert=True)
        return
    if any(is_admin(account.get('telegram_id')) for account in snapshot['accounts']):
        await callback.answer('Удаление администратора запрещено.', show_alert=True)
        return
    await state.set_state(AdminStates.delete_user_confirm)
    await state.update_data(delete_user_id=user['id'])
    identity = f"Telegram ID {user['telegram_id']}" if user['telegram_id'] is not None else f"аккаунт #{user['id']}"
    await safe_edit_or_send(callback.message,
        f'🗑 <b>Удалить пользователя: {identity}?</b>\n\n'
        f"VPN-ключей: {len(snapshot['keys'])}. Платежей в истории: {snapshot['payment_count']}.\n\n"
        'Удалятся учётная запись, её ключи, баланс и история платежей. '
        'VPN-клиенты, созданные ботом, будут удалены с панелей. '
        'На время удаления доступ пользователя блокируется. Действие необратимо.',
        reply_markup=user_delete_confirm_kb(user['id'], account_selector(user)))
    await callback.answer()


@router.callback_query(F.data.startswith('admin_user_delete_confirm:'))
async def confirm_user_deletion(callback: CallbackQuery, state: FSMContext):
    if not is_admin(callback.from_user.id):
        await callback.answer('Нет доступа.', show_alert=True)
        return
    data = await state.get_data()
    user_id = data.get('delete_user_id')
    if (await state.get_state() != AdminStates.delete_user_confirm.state
            or callback.data != f'admin_user_delete_confirm:{user_id}'):
        await callback.answer('Подтверждение устарело. Откройте пользователя заново.', show_alert=True)
        return
    user = db.get_user_by_id(user_id)
    if user is None:
        await callback.answer('Пользователь уже удалён.', show_alert=True)
        return
    await callback.answer()
    await safe_edit_or_send(callback.message, '⏳ Удаляю пользователя и его VPN-клиентов…')
    try:
        deleted = await delete_account_as_admin(user_id, admin_telegram_id=callback.from_user.id)
    except Exception:
        logger.exception('Administrator account deletion did not complete user=%s', user_id)
        await safe_edit_or_send(callback.message,
            'Удаление не завершено. Проверьте доступность VPN-панелей и завершите '
            'незаконченные операции с ключами, затем повторите удаление. '
            'Учётная запись и данные для повторной очистки сохранены.',
            reply_markup=user_delete_confirm_kb(user_id, account_selector(user)))
        return
    await state.clear()
    from bot.handlers.admin.users_list import _show_users_menu
    await _show_users_menu(callback.message, state)
    if not deleted:
        logger.info('Account was already removed user=%s', user_id)
