"""Administrator checkbox drafts for a server's explicit inbound allowlist."""
import logging
import uuid

from aiogram import F, Router
from aiogram.fsm.context import FSMContext
from aiogram.types import CallbackQuery

from core.inbound_selection import parse_inbound_ids, same_inbound_scope
from database.requests import get_server_by_id
from bot.keyboards.admin_servers import INBOUNDS_PER_PAGE, server_inbounds_kb
from bot.services.inbound_selection import apply_server_inbound_selection, load_server_inbounds
from bot.states.admin_states import AdminStates
from bot.utils.admin import is_admin
from bot.utils.admin_dialog import render_admin_dialog
from bot.utils.inbounds import inbound_matches_group
from bot.utils.text import escape_html

router = Router()
logger = logging.getLogger(__name__)
_DRAFT_KEY = 'server_inbound_selection'
_saving: set[str] = set()


async def _current(state: FSMContext, token: str) -> bool:
    data = await state.get_data()
    return (await state.get_state() == AdminStates.server_inbounds.state
            and data.get(_DRAFT_KEY, {}).get('token') == token)


async def _show(message, state, draft, *, notice=''):
    lines = [f"☑️ <b>Инбаунды подписки — {escape_html(draft['name'])}</b>", '']
    if notice:
        lines.extend([notice, ''])
    if draft.get('busy'):
        lines.append('⏳ Загружаю список…' if not draft.get('loaded') else '⏳ Сохраняю и применяю выбор к подпискам…')
    elif draft.get('loaded'):
        lines.extend([
            f"Отмечено: <b>{len(draft['selected'])}</b>. Изменения применятся после сохранения.",
            'Бот добавит отмеченные и уберёт снятые инбаунды у своих подписок.',
            'Новые инбаунды панели автоматически добавляться не будут.',
            '', '⏸ — отключён в панели; 🚫 — исключён префиксом --! в названии.',
        ])
        if not draft['rows']:
            lines.append('\nВ панели нет доступных для выбора инбаундов.')
        if not draft['selected']:
            lines.append('\n⚠️ При сохранении пустого выбора подписки останутся без подключений, выдача новых ключей будет недоступна.')
    await render_admin_dialog(message, state, '\n'.join(lines), reply_markup=server_inbounds_kb(
        draft['token'], draft['rows'], draft['selected'], draft['page'],
        busy=draft.get('busy', False), loaded=draft.get('loaded', False)))


async def _finish(message, state, server_id, notice=None):
    from .servers import render_server_view, render_servers_list
    await state.clear()
    if get_server_by_id(server_id):
        await render_server_view(message, server_id, state, notice=notice)
    else:
        await state.set_state(AdminStates.servers_list)
        await render_servers_list(message, state, notice='Сервер удалён.')


async def _refresh(message, state, draft):
    server = get_server_by_id(draft['server_id'])
    if server is None or not same_inbound_scope(server, draft['expected']):
        await _finish(message, state, draft['server_id'], 'Настройки сервера изменились. Откройте выбор инбаундов заново.')
        return
    draft['busy'] = True
    await state.update_data(**{_DRAFT_KEY: draft})
    await _show(message, state, draft)
    try:
        descriptors = await load_server_inbounds(server)
    except Exception:
        logger.exception('Could not load inbound choices server_id=%s', draft['server_id'])
        if await _current(state, draft['token']):
            draft['busy'] = False
            await state.update_data(**{_DRAFT_KEY: draft})
            await _show(message, state, draft, notice='Не удалось загрузить список из панели. Настройки не изменены; попробуйте обновить список.')
        return
    if not await _current(state, draft['token']):
        return
    current = get_server_by_id(draft['server_id'])
    if current is None or not same_inbound_scope(current, draft['expected']):
        await _finish(message, state, draft['server_id'], 'Настройки сервера изменились. Откройте выбор инбаундов заново.')
        return
    if draft['selected'] is None:
        draft['selected'] = sorted(item.id for item in descriptors if not item.ignored
                                   and inbound_matches_group(item.tag, server.get('inbound_group_id')))
    rows = {item.id: dict(id=item.id, remark=item.remark, protocol=item.protocol, port=item.port,
                          node_id=item.node_id, ignored=item.ignored, available=item.available)
            for item in descriptors}
    for inbound_id in draft['selected']:
        rows.setdefault(inbound_id, dict(id=inbound_id, missing=True))
    draft.update(rows=[rows[key] for key in sorted(rows)], loaded=True, busy=False)
    await state.update_data(**{_DRAFT_KEY: draft})
    await _show(message, state, draft)


async def open_server_inbound_selection(message, state: FSMContext, server_id: int):
    server = get_server_by_id(server_id)
    if server is None:
        return
    selected = parse_inbound_ids(server.get('selected_inbound_ids'))
    expected = {key: server.get(key) for key in (
        'protocol', 'host', 'port', 'web_base_path', 'inbound_group_id', 'selected_inbound_ids')}
    draft = dict(token=uuid.uuid4().hex[:12], server_id=server_id, name=server['name'],
                 expected=expected, selected=None if selected is None else sorted(selected),
                 rows=[], page=0, loaded=False, busy=False)
    await state.set_state(AdminStates.server_inbounds)
    await state.set_data({'server_id': server_id, _DRAFT_KEY: draft})
    await _refresh(message, state, draft)


@router.callback_query(F.data.startswith('admin_server_inbounds:'))
async def show_server_inbounds(callback: CallbackQuery, state: FSMContext):
    if not is_admin(callback.from_user.id):
        await callback.answer('Нет доступа', show_alert=True)
        return
    raw_id = callback.data.split(':', 1)[1]
    if not raw_id.isascii() or not raw_id.isdecimal() or not get_server_by_id(int(raw_id)):
        await callback.answer('Сервер не найден', show_alert=True)
        return
    await callback.answer()
    await open_server_inbound_selection(callback.message, state, int(raw_id))


@router.callback_query(F.data.startswith('asi:'))
async def server_inbound_action(callback: CallbackQuery, state: FSMContext):
    if not is_admin(callback.from_user.id):
        await callback.answer('Нет доступа', show_alert=True)
        return
    parts = callback.data.split(':')
    data = await state.get_data()
    draft = data.get(_DRAFT_KEY)
    if (len(parts) not in (3, 4) or not isinstance(draft, dict)
            or not await _current(state, parts[1]) or callback.message is None
            or callback.message.message_id != data.get('_admin_dialog_message_id')):
        await callback.answer('Этот выбор уже закрыт. Откройте инбаунды из карточки сервера.', show_alert=True)
        return
    # Work on a copy: an awaited panel read must not mutate a newer FSM draft.
    draft = dict(draft, selected=None if draft['selected'] is None else list(draft['selected']))
    action = parts[2]
    if action == 'back':
        await callback.answer()
        await _finish(callback.message, state, draft['server_id'])
        return
    if draft.get('busy') or draft['token'] in _saving:
        await callback.answer('Дождитесь завершения операции.')
        return
    if action == 'refresh':
        await callback.answer()
        await _refresh(callback.message, state, draft)
        return
    if not draft.get('loaded'):
        await callback.answer('Сначала загрузите список инбаундов.', show_alert=True)
        return
    if action == 'save':
        _saving.add(draft['token'])
        try:
            await callback.answer()
            draft['busy'] = True
            await state.update_data(**{_DRAFT_KEY: draft})
            await _show(callback.message, state, draft)
            try:
                result = await apply_server_inbound_selection(draft['server_id'], draft['selected'], expected=draft['expected'])
            except Exception:
                logger.exception('Could not save inbound choices server_id=%s', draft['server_id'])
                result = {'status': 'failed'}
        finally:
            _saving.discard(draft['token'])
        if not await _current(state, draft['token']):
            return
        if result['status'] == 'saved':
            notice = f"✅ Выбор инбаундов сохранён: {len(draft['selected'])}."
            if result['sync_pending']:
                notice += '\nЧасть подписок пока не обновлена. Бот повторит синхронизацию автоматически.'
            else:
                notice += '\nСостав подписок обновлён. Для получения изменений пользователю нужно обновить подписку в VPN-приложении.'
            await _finish(callback.message, state, draft['server_id'], notice)
            return
        if result['status'] == 'changed':
            await _finish(callback.message, state, draft['server_id'], 'Настройки сервера изменились. Откройте выбор инбаундов заново.')
            return
        notices = {
            'busy': 'Сейчас идёт другая синхронизация. Попробуйте сохранить ещё раз.',
            'invalid': 'Некоторые отмеченные инбаунды удалены или исключены в панели. Обновите список и снимите с них галочки.',
            'failed': 'Не удалось проверить инбаунды в панели. Выбор не сохранён; попробуйте ещё раз.',
        }
        draft['busy'] = False
        await state.update_data(**{_DRAFT_KEY: draft})
        await _show(callback.message, state, draft, notice=notices[result['status']])
        return
    selected = set(draft['selected'])
    if action in ('t', 'p'):
        if len(parts) != 4 or not parts[3].isascii() or not parts[3].isdecimal():
            await callback.answer('Некорректный выбор.', show_alert=True)
            return
        value = int(parts[3])
        if action == 'p':
            draft['page'] = max(0, min(value, max(0, (len(draft['rows']) - 1) // INBOUNDS_PER_PAGE)))
        else:
            item = next((item for item in draft['rows'] if item['id'] == value), None)
            if item is None or (value not in selected and (item.get('missing') or item.get('ignored'))):
                await callback.answer('Инбаунд не найден или исключён префиксом --! в названии.', show_alert=True)
                return
            selected.symmetric_difference_update({value})
    elif action == 'all':
        selected = {item['id'] for item in draft['rows'] if not item.get('missing') and not item.get('ignored')}
    elif action == 'none':
        selected.clear()
    else:
        await callback.answer()
        return
    draft['selected'] = sorted(selected)
    await state.update_data(**{_DRAFT_KEY: draft})
    await callback.answer()
    await _show(callback.message, state, draft)
