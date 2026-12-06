"""
Handlers for the “Bot Settings” section.

Manage updating, stopping the bot and editing texts.
"""

from localization import text as _tr
import asyncio
import hashlib
import logging
import os
import sys
from pathlib import Path
from aiogram import Router, F
from aiogram.types import CallbackQuery, Message, InlineKeyboardButton, FSInputFile
from aiogram.fsm.context import FSMContext
from aiogram.filters import Command
from aiogram.utils.keyboard import InlineKeyboardBuilder

from bot.utils.admin import is_admin
from bot.utils.placeholder_help import EDITOR_PLACEHOLDER_HELP
from bot.version import BOT_COMMIT, BOT_RELEASE
from bot.keyboards.admin import (
    bot_settings_kb,
    device_limit_mode_kb,
    extensions_diagnostics_kb,
    extensions_details_kb,
    update_confirm_kb,
    update_rollback_entry_kb,
    update_rollback_points_kb,
    update_rollback_confirm_kb,
    force_overwrite_confirm_kb,
    stop_bot_confirm_kb,
    back_and_home_kb,
    admin_logs_menu_kb,
)
from bot.states.admin_states import AdminStates
from database.requests import (
    DEVICE_LIMIT_MODE_HWID,
    DEVICE_LIMIT_MODE_IP,
    get_active_servers,
    get_device_limit_mode,
    set_device_limit_mode,
    set_setting,
)

logger = logging.getLogger(__name__)

from bot.utils.text import escape_html, get_message_text_for_storage, safe_edit_or_send

router = Router()


def _installed_bot_version_text() -> str:
    """Return the installed release and commit block for update screens."""
    return (
        _tr('system.installed_bot_version_text.1', p0=f'{escape_html(BOT_RELEASE)}', p1=f'{escape_html(BOT_COMMIT)}')
    )


_EXTENSION_STATUS_LABELS = {
    'ok': _tr('system.module.1'),
    'directory_missing': _tr('system.module.2'),
    'not_directory': _tr('system.module.3'),
}

_EXTENSION_LOAD_REASON_LABELS = {
    'not_loaded': _tr('system.module.4'),
    'disabled': _tr('system.module.5'),
    'directory_missing': _tr('system.module.2'),
    'not_directory': _tr('system.module.3'),
}

_EXTENSION_REGISTRATION_LABELS = {
    'actions': 'actions',
    'action_policies': 'action policies',
    'guards': 'guards',
    'page_hooks': 'hooks',
    'pricing_policies': 'pricing',
    'promo_reward_policies': 'promo rewards',
    'referral_reward_policies': 'referral rewards',
    'key_lifecycle_hooks': 'key lifecycle',
    'event_handlers': _tr('system.module.6'),
    'task_handlers': _tr('system.module.7'),
    'payment_providers': 'payment providers',
    'callback_handlers': 'callbacks',
    'input_handlers': _tr('system.module.8'),
    'user_access_guards': 'user access',
    'schemas': 'schemas',
    'settings': 'settings',
}

_EXTENSION_UI_TOKENS: dict[str, dict[str, object]] = {}


# ============================================================================
# MAIN SETTINGS MENU
# ============================================================================

@router.callback_query(F.data == "admin_bot_settings")
async def show_bot_settings(callback: CallbackQuery, state: FSMContext):
    """Shows the bot settings menu."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return

    text = (
        _tr('system.show_bot_settings.1')
    )

    await safe_edit_or_send(callback.message,
        text,
        reply_markup=bot_settings_kb()
    )
    await callback.answer()


async def _render_device_limit_screen(
    message: Message,
    *,
    problems: list[dict[str, str]] | None = None,
) -> None:
    """Render the operational client limit selector and optional diagnostics."""
    mode = get_device_limit_mode()
    current = _tr('system.render_device_limit_screen.1') if mode == DEVICE_LIMIT_MODE_IP else _tr('system.render_device_limit_screen.2')
    text = (
        _tr('system.render_device_limit_screen.3', p0=f'{current}')
    )
    if problems:
        rows = []
        for problem in problems:
            name = escape_html(problem.get('name') or _tr('system.render_device_limit_screen.4'))
            version = escape_html(problem.get('version') or _tr('servers.build_server_view.14'))
            reason = escape_html(problem.get('reason') or _tr('system.render_device_limit_screen.5'))
            rows.append(
                _tr('system.render_device_limit_screen.6', p0=f'{name}', p1=f'{version}', p2=f'{reason}')
            )
        text += (
            _tr('system.render_device_limit_screen.7') + "\n".join(rows)
        )
    await safe_edit_or_send(
        message,
        text,
        reply_markup=device_limit_mode_kb(mode),
    )


@router.callback_query(F.data == "admin_device_limit")
async def show_device_limit_mode(callback: CallbackQuery, state: FSMContext):
    """Show the global IP/HWID limit mode selector."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    await _render_device_limit_screen(callback.message)
    await callback.answer()


async def _find_incompatible_hwid_panels() -> list[dict[str, str]]:
    """Refresh active primary panels and return those lacking HWID support."""
    from bot.services.vpn_api import (
        get_client_from_server_data,
        refresh_client_capabilities,
        supports_client_hwids,
    )

    problems: list[dict[str, str]] = []
    semaphore = asyncio.Semaphore(4)

    async def inspect_panel(server: dict) -> None:
        async with semaphore:
            client = get_client_from_server_data(server)
            try:
                await refresh_client_capabilities(client, force=True)
            except Exception as exc:
                problems.append({
                    'name': str(server.get('name') or server.get('id') or ''),
                    'version': str(getattr(client, 'panel_version', None) or ''),
                    'reason': _tr('system.inspect_panel.1', p0=f'{type(exc).__name__}'),
                })
                return
            if not supports_client_hwids(client):
                problems.append({
                    'name': str(server.get('name') or server.get('id') or ''),
                    'version': str(getattr(client, 'panel_version', None) or ''),
                    'reason': _tr('system.inspect_panel.2'),
                })

    await asyncio.gather(*(inspect_panel(server) for server in get_active_servers()))
    return sorted(problems, key=lambda item: item['name'].casefold())


@router.callback_query(F.data.startswith("admin_device_limit_set:"))
async def set_device_limit_mode_handler(callback: CallbackQuery, state: FSMContext):
    """Change the mode, gating HWID activation on live panel versions."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    target = str(callback.data or '').rsplit(':', 1)[-1]
    if target not in {DEVICE_LIMIT_MODE_IP, DEVICE_LIMIT_MODE_HWID}:
        await callback.answer(_tr('system.set_device_limit_mode_handler.1'), show_alert=True)
        return
    if target == get_device_limit_mode():
        await _render_device_limit_screen(callback.message)
        await callback.answer()
        return
    if target == DEVICE_LIMIT_MODE_HWID:
        await safe_edit_or_send(
            callback.message,
            _tr('system.set_device_limit_mode_handler.2'),
        )
        problems = await _find_incompatible_hwid_panels()
        if problems:
            await _render_device_limit_screen(callback.message, problems=problems)
            await callback.answer(_tr('system.set_device_limit_mode_handler.3'), show_alert=True)
            return
    set_device_limit_mode(target)
    logger.info(
        "device_limit_mode_changed mode=%s admin_id=%s",
        target,
        callback.from_user.id,
    )
    await _render_device_limit_screen(callback.message)
    await callback.answer(_tr('system.set_device_limit_mode_handler.4'))



















































# ============================================================================
# MANUAL UPDATE OF THE BOT (COMMAND /UPDATE)
# ============================================================================



# ============================================================================
# BOT UPDATE (INTERFACE)
# ============================================================================


















# ============================================================================
# CHANGING TEXTS (STUB)
# ============================================================================

# ============================================================================
# CHANGING TEXTS
# ============================================================================

from bot.states.admin_states import AdminStates

@router.callback_query(F.data == "admin_edit_texts")
async def edit_texts_menu(callback: CallbackQuery, state: FSMContext):
    """Menu for selecting text for editing."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    from aiogram.utils.keyboard import InlineKeyboardBuilder
    from bot.keyboards.admin import back_and_home_kb
    
    builder = InlineKeyboardBuilder()
    
    builder.row(InlineKeyboardButton(text=_tr('system.edit_texts_menu.1'), callback_data="edit_text:main"))
    builder.row(InlineKeyboardButton(text=_tr('system.edit_texts_menu.2'), callback_data="edit_text:help"))
    builder.row(InlineKeyboardButton(text=_tr('system.edit_texts_menu.3'), callback_data="edit_text:prepayment"))
    builder.row(InlineKeyboardButton(text=_tr('system.edit_texts_menu.4'), callback_data="edit_text:key_delivery"))
    builder.row(InlineKeyboardButton(text=_tr('system.edit_texts_menu.5'), callback_data="edit_link:news"))
    builder.row(InlineKeyboardButton(text=_tr('system.edit_texts_menu.6'), callback_data="edit_link:support"))
    
    builder.row(InlineKeyboardButton(text=_tr('system.extension_settings_kb.7'), callback_data="admin_bot_settings"))
    
    await safe_edit_or_send(callback.message, 
        _tr('system.edit_texts_menu.7'),
        reply_markup=builder.as_markup()
    )
    await callback.answer()


@router.callback_query(F.data.startswith("edit_text:"))
async def edit_text_start(callback: CallbackQuery, state: FSMContext):
    """Start editing specific text using a universal editor."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return

    from bot.handlers.admin.message_editor import show_message_editor
    
    key = callback.data.split(":")[1]
    
    # White list of valid keys - protection against injection of an arbitrary settings key
    ALLOWED_KEYS = {
        'main',
        'help',
        'prepayment',
        'key_delivery',
    }
    
    if key not in ALLOWED_KEYS:
        await callback.answer(_tr('system.edit_text_start.1'), show_alert=True)
        return
    
    current_allowed_types = ['text'] if key == 'key_delivery' else ['text', 'photo', 'video', 'animation']
    
    await show_message_editor(
        callback.message, state,
        key=key,
        back_callback='admin_edit_texts',
        help_text=EDITOR_PLACEHOLDER_HELP.get(key),
        allowed_types=current_allowed_types,
    )
    await callback.answer()


# ============================================================================
# EDITING LINK BUTTONS (NEWS, SUPPORT) in JSON help pages
# ============================================================================

import json

def _get_help_button(btn_id: str) -> dict:
    from database.requests import get_page
    row = get_page('help')
    if not row:
        return {}
    buttons_json = row.get('buttons_custom') or row.get('buttons_default', '[]')
    if not buttons_json:
        buttons_json = '[]'
    try:
        buttons = json.loads(buttons_json)
        for btn in buttons:
            if btn.get('id') == btn_id:
                return btn
    except Exception:
        pass
    return {}

def _update_help_button(btn_id: str, updates: dict) -> None:
    from database.requests import get_page, update_page_custom
    row = get_page('help')
    if not row:
        return
    buttons_json = row.get('buttons_custom') or row.get('buttons_default', '[]')
    if not buttons_json:
        buttons_json = '[]'
    try:
        buttons = json.loads(buttons_json)
        found = False
        for btn in buttons:
            if btn.get('id') == btn_id:
                btn.update(updates)
                found = True
                break
        if found:
            update_page_custom('help', buttons=json.dumps(buttons, ensure_ascii=False))
    except Exception as e:
        import logging
        logging.getLogger(__name__).error(f"Error updating help button: {e}")


@router.callback_query(F.data.startswith("edit_link:"))
async def edit_link_menu(callback: CallbackQuery, state: FSMContext):
    """Link button editing menu."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    from aiogram.utils.keyboard import InlineKeyboardBuilder
    
    link_type = callback.data.split(":")[1]
    
    if link_type not in ('news', 'support'):
        await callback.answer(_tr('system.edit_text_start.1'), show_alert=True)
        return
    
    btn_id = f"btn_{link_type}"
    btn_data = _get_help_button(btn_id)
    
    current_url = btn_data.get('action_value', _tr('system.edit_link_menu.1'))
    is_hidden = btn_data.get('is_hidden', False)
    
    # Label is stored with '📢' or '💬' emoji, let's try to cut it off if there is one
    raw_label = btn_data.get('label', _tr('system.edit_link_menu.2') if link_type == 'news' else _tr('system.edit_link_menu.3'))
    button_name = raw_label[2:] if raw_label.startswith('📢 ') or raw_label.startswith('💬 ') else raw_label
    
    # Titles for the header
    titles = {
        'news': _tr('system.edit_link_menu.2'),
        'support': _tr('system.edit_link_menu.3')
    }
    
    hidden_status = _tr('system.edit_link_menu.4') if is_hidden else _tr('system.edit_link_menu.5')
    
    builder = InlineKeyboardBuilder()
    
    builder.row(InlineKeyboardButton(
        text=_tr('system.edit_link_menu.6'),
        callback_data=f"edit_link_url:{link_type}"
    ))
    builder.row(InlineKeyboardButton(
        text=_tr('system.edit_link_menu.9', p0=f"{(_tr('system.edit_link_menu.7') if is_hidden else _tr('system.edit_link_menu.8'))}"),
        callback_data=f"toggle_link_hidden:{link_type}"
    ))
    builder.row(InlineKeyboardButton(
        text=_tr('system.edit_link_menu.10', p0=f'{button_name}'),
        callback_data=f"edit_link_name:{link_type}"
    ))
    builder.row(InlineKeyboardButton(
        text=_tr('system.extension_settings_kb.7'),
        callback_data="admin_edit_texts"
    ))
    
    await safe_edit_or_send(callback.message, 
        _tr('system.edit_link_menu.11', p0=f'{titles[link_type]}', p1=f'{current_url}', p2=f'{button_name}', p3=f'{hidden_status}'),
        reply_markup=builder.as_markup()
    )
    await callback.answer()


@router.callback_query(F.data.startswith("edit_link_url:"))
async def edit_link_url_start(callback: CallbackQuery, state: FSMContext):
    """Start editing the link URL."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    from bot.keyboards.admin import cancel_kb
    
    link_type = callback.data.split(":")[1]
    
    if link_type not in ('news', 'support'):
        await callback.answer(_tr('system.edit_text_start.1'), show_alert=True)
        return
    
    btn_id = f"btn_{link_type}"
    btn_data = _get_help_button(btn_id)
    current_url = btn_data.get('action_value', _tr('system.edit_link_menu.1'))
    
    titles = {
        'news': _tr('system.edit_link_menu.2'),
        'support': _tr('system.edit_link_menu.3')
    }
    
    await state.set_state(AdminStates.waiting_for_link_url)
    await state.update_data(editing_btn_id=btn_id, return_to=f"edit_link:{link_type}", editing_message=callback.message)
    
    await safe_edit_or_send(callback.message, 
        _tr('system.edit_link_url_start.1', p0=f'{titles[link_type]}', p1=f'{current_url}'),
        reply_markup=cancel_kb(f"edit_link:{link_type}")
    )
    await callback.answer()


@router.message(AdminStates.waiting_for_link_url, ~F.text.startswith('/'))
async def edit_link_url_save(message: Message, state: FSMContext):
    """Saving a new link."""
    if not is_admin(message.from_user.id):
        return
    
    from bot.keyboards.admin import back_and_home_kb, cancel_kb
    from bot.utils.text import get_message_text_for_storage
    
    data = await state.get_data()
    btn_id = data.get('editing_btn_id')
    return_to = data.get('return_to', 'admin_edit_texts')
    editing_message = data.get('editing_message')
    
    if not btn_id:
        await state.clear()
        await safe_edit_or_send(message, _tr('groups.group_edit_name_handler.1'), force_new=True)
        return
    
    new_value = get_message_text_for_storage(message, 'plain')
    
    # URL Validation
    if not new_value.startswith(('http://', 'https://')):
        await safe_edit_or_send(message,
            _tr('system.edit_link_url_save.1', p0=f'{new_value}'),
            reply_markup=cancel_kb(return_to)
        )
        return
    
    # Deleting a user's message
    try:
        await message.delete()
    except Exception:
        pass
    
    _update_help_button(btn_id, {'action_type': 'url', 'action_value': new_value})
    await state.clear()
    
    # Redrawing the message
    if editing_message:
        try:
            await safe_edit_or_send(editing_message,
                _tr('system.edit_link_url_save.2', p0=f'{new_value}'),
                reply_markup=back_and_home_kb(return_to)
            )
        except Exception:
            await safe_edit_or_send(message,
                _tr('system.edit_link_url_save.2', p0=f'{new_value}'),
                reply_markup=back_and_home_kb(return_to),
                force_new=True
            )
    else:
        await safe_edit_or_send(message,
            _tr('system.edit_link_url_save.2', p0=f'{new_value}'),
            reply_markup=back_and_home_kb(return_to),
            force_new=True
        )


@router.callback_query(F.data.startswith("toggle_link_hidden:"))
async def toggle_link_hidden(callback: CallbackQuery, state: FSMContext):
    """Switching the visibility of a link button."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    link_type = callback.data.split(":")[1]
    
    if link_type not in ('news', 'support'):
        await callback.answer(_tr('system.edit_text_start.1'), show_alert=True)
        return
    
    btn_id = f"btn_{link_type}"
    btn_data = _get_help_button(btn_id)
    current_status = btn_data.get('is_hidden', False)
    
    _update_help_button(btn_id, {'is_hidden': not current_status})
    
    # Returning to the link editing menu
    await edit_link_menu(callback, state)


@router.callback_query(F.data.startswith("edit_link_name:"))
async def edit_link_name_start(callback: CallbackQuery, state: FSMContext):
    """Start editing the name of the link button."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    from bot.keyboards.admin import cancel_kb
    
    link_type = callback.data.split(":")[1]
    
    if link_type not in ('news', 'support'):
        await callback.answer(_tr('system.edit_text_start.1'), show_alert=True)
        return
    
    btn_id = f"btn_{link_type}"
    btn_data = _get_help_button(btn_id)
    
    raw_label = btn_data.get('label', _tr('system.edit_link_menu.2') if link_type == 'news' else _tr('system.edit_link_menu.3'))
    current_name = raw_label[2:] if raw_label.startswith('📢 ') or raw_label.startswith('💬 ') else raw_label
    
    titles = {
        'news': _tr('system.edit_link_menu.2'),
        'support': _tr('system.edit_link_menu.3')
    }
    
    await state.set_state(AdminStates.waiting_for_link_button_name)
    await state.update_data(editing_btn_id=btn_id, link_type=link_type)
    
    await safe_edit_or_send(callback.message, 
        _tr('system.edit_link_name_start.1', p0=f'{titles[link_type]}', p1=f'{current_name}'),
        reply_markup=cancel_kb(f"edit_link:{link_type}")
    )
    await callback.answer()


@router.message(AdminStates.waiting_for_link_button_name)
async def edit_link_name_save(message: Message, state: FSMContext):
    """Saving the new name of the link button."""
    from bot.keyboards.admin import back_and_home_kb
    
    data = await state.get_data()
    btn_id = data.get('editing_btn_id')
    link_type = data.get('link_type')
    
    if not btn_id:
        await state.clear()
        await safe_edit_or_send(message, _tr('groups.group_edit_name_handler.1'), force_new=True)
        return
    
    from bot.utils.text import get_message_text_for_storage
    
    new_name = get_message_text_for_storage(message, 'plain')[:30]
    
    if len(new_name) < 1:
        await safe_edit_or_send(message,
            _tr('system.edit_link_name_save.1'),
            reply_markup=back_and_home_kb(f"edit_link:{link_type}" if link_type else "admin_edit_texts")
        )
        return
    
    new_label = f"📢 {new_name}" if link_type == 'news' else f"💬 {new_name}"
    _update_help_button(btn_id, {'label': new_label})
    
    await state.clear()
    
    await safe_edit_or_send(message,
        _tr('system.edit_link_name_save.2', p0=f'{new_name}'),
        reply_markup=back_and_home_kb(f"edit_link:{link_type}" if link_type else "admin_edit_texts"),
        force_new=True
    )




# ============================================================================
# STOP BOT
# ============================================================================

@router.callback_query(F.data == "admin_stop_bot")
async def show_stop_bot_confirm(callback: CallbackQuery, state: FSMContext):
    """Shows a confirmation window for stopping the bot."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    await safe_edit_or_send(callback.message, 
        _tr('system.show_stop_bot_confirm.1'),
        reply_markup=stop_bot_confirm_kb()
    )
    await callback.answer()


@router.callback_query(F.data == "admin_stop_bot_confirm")
async def stop_bot_confirmed(callback: CallbackQuery, state: FSMContext):
    """Bot stop confirmation - stops polling."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    await safe_edit_or_send(callback.message, 
        _tr('system.stop_bot_confirmed.1')
    )
    await callback.answer(_tr('system.stop_bot_confirmed.2'), show_alert=True)
    
    logger.info(f"🛑 Бот остановлен администратором {callback.from_user.id}")
    
    # We give time to send the message
    await asyncio.sleep(1)
    
    # Finishing the script
    sys.exit(0)


# ============================================================================
# DOWNLOADING LOGS
# ============================================================================

@router.callback_query(F.data == "admin_logs_menu")
async def show_logs_menu(callback: CallbackQuery, state: FSMContext):
    """Log download menu."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
        
    await safe_edit_or_send(callback.message, 
        _tr('system.show_logs_menu.1'),
        reply_markup=admin_logs_menu_kb()
    )
    await callback.answer()

@router.callback_query(F.data == "admin_download_log_full")
async def download_log_full(callback: CallbackQuery, state: FSMContext):
    """Download the full log."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    log_path = "logs/bot.log"
    if not os.path.exists(log_path):
        await callback.answer(_tr('system.download_log_full.1'), show_alert=True)
        return
    
    # We respond to the callback before sending the file to avoid a timeout
    await callback.answer()
    
    await callback.message.answer_document(
        document=FSInputFile(log_path, filename="bot.log"),
        caption=_tr('system.download_log_full.2')
    )
    await callback.answer()

@router.callback_query(F.data == "admin_download_log_errors")
async def download_log_errors(callback: CallbackQuery, state: FSMContext):
    """Downloading a log with errors."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    log_path = "logs/bot.log"
    error_log_path = "logs/errors.log"
    
    if not os.path.exists(log_path):
        await callback.answer(_tr('system.download_log_full.1'), show_alert=True)
        return
    
    try:
        with open(log_path, 'r', encoding='utf-8') as f_in, open(error_log_path, 'w', encoding='utf-8') as f_out:
            capturing = False
            for line in f_in:
                # Start of a new entry in the log format [2026-...
                if line.startswith('['):
                    if ' [ERROR] ' in line or ' [WARNING] ' in line or ' [CRITICAL] ' in line or ' [EXCEPTION] ' in line:
                        capturing = True
                        f_out.write(line)
                    else:
                        capturing = False
                elif capturing:
                    # Traceback lines
                    f_out.write(line)
    except Exception as e:
        logger.error(f"Ошибка при формировании лога ошибок: {e}")
        await callback.answer(_tr('system.download_log_errors.1'), show_alert=True)
        return
    
    if not os.path.exists(error_log_path) or os.path.getsize(error_log_path) == 0:
        await callback.answer(_tr('system.download_log_errors.2'), show_alert=True)
        return
    
    # We respond to the callback before sending the file to avoid a timeout
    await callback.answer()
        
    await callback.message.answer_document(
        document=FSInputFile(error_log_path, filename="errors.log"),
        caption=_tr('system.download_log_errors.3')
    )




@router.callback_query(F.data == "admin_clear_logs_confirm")
async def confirm_clear_logs(callback: CallbackQuery, state: FSMContext):
    """Shows a warning before clearing logs."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    from aiogram.utils.keyboard import InlineKeyboardBuilder
    from bot.keyboards.admin import back_button
    
    builder = InlineKeyboardBuilder()
    builder.row(InlineKeyboardButton(text=_tr('system.confirm_clear_logs.1'), callback_data="admin_clear_logs_do"))
    builder.row(back_button("admin_logs_menu"))
    
    await safe_edit_or_send(callback.message,
        _tr('system.confirm_clear_logs.2'),
        reply_markup=builder.as_markup()
    )
    await callback.answer()

@router.callback_query(F.data == "admin_clear_logs_do")
async def do_clear_logs(callback: CallbackQuery, state: FSMContext):
    """Clears log files."""
    if not is_admin(callback.from_user.id):
        await callback.answer(_tr('broadcast.show_broadcast_menu.1'), show_alert=True)
        return
    
    try:
        import glob
        
        # Clearing current files
        for log_path in ["logs/bot.log", "logs/errors.log"]:
            if os.path.exists(log_path):
                with open(log_path, 'w', encoding='utf-8') as f:
                    f.write("") 
                    
        # Delete old log files (bot.log.1, bot.log.2, etc.)
        for old_log in glob.glob("logs/bot.log.*"):
            if os.path.exists(old_log):
                try:
                    os.remove(old_log)
                except Exception as e:
                    logger.error(f"Не удалось удалить старый лог {old_log}: {e}")
                
        await callback.answer(_tr('system.do_clear_logs.1'), show_alert=True)
    except Exception as e:
        logger.error(f"Ошибка при очистке логов: {e}")
        await callback.answer(_tr('system.do_clear_logs.2', p0=f'{e}'), show_alert=True)
    
    await show_logs_menu(callback, state)
