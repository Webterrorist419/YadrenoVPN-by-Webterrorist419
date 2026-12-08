"""Exercise ID selection through SQLite, Telegram drafts and panel reconciliation."""
import asyncio
from copy import deepcopy
from pathlib import Path
import unittest
from unittest.mock import AsyncMock, patch

try:
    import test_local_changes as fixtures
except ModuleNotFoundError:
    from checks import test_local_changes as fixtures

from core.inbound_selection import parse_inbound_ids
from database import connection, requests as db
from bot.services.panels.base import build_inbound_descriptor
from bot.services.panels.xui import XUIClient


class InboundSelectionTests(unittest.TestCase):
    setUp = fixtures.DatabaseTests.setUp
    key = fixtures.DatabaseTests.key
    state = fixtures.AdministrationTests.state

    def tearDown(self):
        from bot.services.vpn_api import close_all_clients
        asyncio.run(close_all_clients())
        fixtures.DatabaseTests.tearDown(self)

    def callback(self, data, actor=1):
        callback = fixtures.AdministrationTests.callback(self, data, actor)
        callback.message.message_id = 55
        return callback

    def topology(self):
        return [build_inbound_descriptor(dict(id=value, protocol='vless', port=440 + value,
                                              remark=f'inbound {value}', tag=f'generated-{value}'))
                for value in (1, 2, 3)]

    def test_v136_upgrade_preserves_servers_and_rolls_back_on_failure(self):
        from database import migrations
        connection.DB_PATH = Path(self.temporary.name) / 'v136.sqlite'
        with connection.get_db() as conn:
            migrations.migration_initial(conn)
            migrations.migration_135(conn)
            migrations.migration_136(conn)
            migrations.set_version(conn, 136)
            conn.execute("INSERT INTO servers(id,name,host,port,web_base_path,login,password,inbound_group_id) "
                         "VALUES(1,'kept','vpn.example',443,'/','admin','kept-password',7)")
        def fail(conn):
            migrations.migration_137(conn)
            raise RuntimeError('interrupted upgrade')
        with patch.dict(migrations.MIGRATIONS, {137: fail}), self.assertRaises(RuntimeError):
            migrations.run_migrations()
        with connection.get_db() as conn:
            self.assertNotIn('selected_inbound_ids', [row['name'] for row in conn.execute('PRAGMA table_info(servers)')])
            self.assertEqual(conn.execute('SELECT version FROM schema_version').fetchone()[0], 136)
        migrations.run_migrations()
        original = db.get_server_by_id(1)
        self.assertEqual((original['name'], original['password'], original['inbound_group_id']),
                         ('kept', 'kept-password', 7))
        self.assertIsNone(original['selected_inbound_ids'])
        self.assertTrue(db.set_server_inbound_selection(1, [3, 1, 3], expected=original))
        migrations.run_migrations()
        self.assertEqual(db.get_server_by_id(1)['selected_inbound_ids'], '[1,3]')

    def test_selection_is_per_server_and_reaches_key_and_group_reads(self):
        from bot.services.vpn_api import _build_server_data_from_key
        key_id = self.key(1)
        original = db.get_server_by_id(1)
        self.assertTrue(db.set_server_inbound_selection(1, [3, 1, 3], expected=original))
        self.assertFalse(db.set_server_inbound_selection(1, [2], expected=original))
        self.assertIsNone(db.get_server_by_id(2)['selected_inbound_ids'])
        key = db.get_vpn_key_by_id(key_id)
        self.assertEqual(_build_server_data_from_key(key)['selected_inbound_ids'], '[1,3]')
        self.assertEqual(db.get_active_servers_by_group(1)[0]['selected_inbound_ids'], '[1,3]')
        for invalid in ('', 'null', '{}', '[true]', '[0]', '[1.5]', [-1], ['1']):
            with self.subTest(value=invalid), self.assertRaises(ValueError):
                db.update_server(1, selected_inbound_ids=invalid)
        self.assertEqual(parse_inbound_ids('[]'), frozenset())
        self.assertIsNone(parse_inbound_ids(None))
        self.assertEqual(db.get_server_by_id(1)['selected_inbound_ids'], '[1,3]')

    def test_adapter_uses_ids_despite_tag_changes_and_excludes_disabled_unselected(self):
        async def scenario():
            panel = XUIClient(dict(db.get_server_by_id(1), inbound_group_id=7,
                                   selected_inbound_ids='[1,3,4]'))
            raw = [
                dict(id=1, protocol='vless', tag='generated', remark='Renamed'),
                dict(id=2, protocol='trojan', tag='matches--7', enable=False),
                dict(id=3, protocol='vless', tag='other', enable=False),
                dict(id=4, protocol='vless', remark=' --!hidden'),
                dict(id=5, protocol='vless', tag='new--7'),
            ]
            descriptors = [build_inbound_descriptor(item) for item in raw]
            panel._get_all_inbound_descriptors = AsyncMock(return_value=descriptors)
            panel._all_inbounds = AsyncMock(return_value=raw)
            self.assertEqual([item['id'] for item in await panel.get_inbounds()], [1, 3])
            self.assertEqual([item.id for item in await panel.get_inbound_descriptors()], [1, 3])
            self.assertEqual(panel._inbound_sync_scopes(descriptors), ({1}, {2, 4, 5}, {3}))
            panel.selected_inbound_ids = frozenset({99})
            panel._request = AsyncMock()
            result = await panel.provision_client(email='user_missing_selection')
            self.assertFalse(result.complete)
            self.assertEqual(result.attached_inbound_ids, set())
            panel._request.assert_not_awaited()
            # Existing installations retain the old group until checkboxes are saved.
            panel.selected_inbound_ids = None
            self.assertEqual([item.id for item in await panel.get_inbound_descriptors()], [2, 5])
        asyncio.run(scenario())

    def test_checkbox_drafts_require_admin_and_save_and_keep_refresh_selection(self):
        from bot.handlers.admin import server_inbounds as ui
        state = self.state()
        descriptors = self.topology()
        screens = []
        async def render(message, state, text, **kwargs):
            await state.update_data(_admin_dialog_message_id=message.message_id)
            screens.append((text, kwargs['reply_markup']))
            return message
        async def scenario():
            with patch.object(ui, 'render_admin_dialog', new=render), \
                    patch.object(ui, 'load_server_inbounds', new=AsyncMock(side_effect=lambda server: list(descriptors))), \
                    patch('bot.services.inbound_selection.load_server_inbounds', new=AsyncMock(side_effect=lambda server: list(descriptors))), \
                    patch('bot.handlers.admin.servers.render_server_view', new=AsyncMock()):
                await ui.show_server_inbounds(self.callback('admin_server_inbounds:1', actor=999), state)
                self.assertIsNone(await state.get_state())
                await ui.show_server_inbounds(self.callback('admin_server_inbounds:1'), state)
                draft = (await state.get_data())['server_inbound_selection']
                prefix = f"asi:{draft['token']}:"
                self.assertEqual(draft['selected'], [1, 2, 3])
                await ui.server_inbound_action(self.callback(prefix + 't:2', actor=999), state)
                await ui.server_inbound_action(self.callback('asi:old-token:none'), state)
                self.assertEqual((await state.get_data())['server_inbound_selection']['selected'], [1, 2, 3])
                await ui.server_inbound_action(self.callback(prefix + 't:2'), state)
                self.assertIsNone(db.get_server_by_id(1)['selected_inbound_ids'])
                descriptors.append(build_inbound_descriptor(dict(id=4, protocol='trojan')))
                await ui.server_inbound_action(self.callback(prefix + 'refresh'), state)
                self.assertEqual((await state.get_data())['server_inbound_selection']['selected'], [1, 3])
                await ui.server_inbound_action(self.callback(prefix + 'back'), state)
                self.assertIsNone(db.get_server_by_id(1)['selected_inbound_ids'])
                await ui.show_server_inbounds(self.callback('admin_server_inbounds:1'), state)
                prefix = f"asi:{(await state.get_data())['server_inbound_selection']['token']}:"
                await ui.server_inbound_action(self.callback(prefix + 'none'), state)
                await ui.server_inbound_action(self.callback(prefix + 't:1'), state)
                await ui.server_inbound_action(self.callback(prefix + 'save'), state)
                self.assertEqual(db.get_server_by_id(1)['selected_inbound_ids'], '[1]')
                self.assertIsNone(await state.get_state())
        asyncio.run(scenario())

    def test_checkbox_pagination_keeps_offscreen_choices_and_short_callbacks(self):
        from bot.keyboards.admin_servers import server_inbounds_kb
        rows = [dict(id=value, protocol='vless', port=443, remark='Name') for value in range(1, 31)]
        keyboard = server_inbounds_kb('abcdef123456', rows, [1, 17], page=1)
        buttons = [button for row in keyboard.inline_keyboard for button in row]
        self.assertTrue(next(button for button in buttons if button.callback_data.endswith(':t:17')).text.startswith('✅'))
        self.assertTrue(any(button.text == '💾 Сохранить (2)' for button in buttons))
        self.assertFalse(any(button.callback_data.endswith(':t:1') for button in buttons))
        self.assertTrue(all(len(button.callback_data.encode()) <= 64 for button in buttons))

    def test_new_server_starts_empty_and_opens_checkboxes_after_confirmation(self):
        from bot.handlers.admin import servers
        state = self.state()
        callback = self.callback('admin_server_add_save')
        async def scenario():
            await state.update_data(connection_test_passed=True, auth_method=servers.AUTH_API_TOKEN,
                                    server_data=dict(name='New panel', host='new.example', port=443,
                                                     web_base_path='/', api_token='test-token'))
            with patch.object(servers, 'render_admin_dialog', new=AsyncMock(return_value=callback.message)), \
                    patch('bot.handlers.admin.server_inbounds.open_server_inbound_selection', new=AsyncMock()) as open_choices:
                await servers.add_server_save(callback, state)
            server = next(item for item in db.get_all_servers() if item['name'] == 'New panel')
            self.assertEqual(server['selected_inbound_ids'], '[]')
            self.assertIsNone(server['inbound_group_id'])
            open_choices.assert_awaited_once_with(callback.message, state, server['id'])
        asyncio.run(scenario())

    def test_save_rejects_stale_missing_or_unavailable_panel_without_changing_selection(self):
        from bot.services.inbound_selection import apply_server_inbound_selection
        from bot.services.panel_sync_coordinator import panel_sync_coordinator
        expected = db.get_server_by_id(1)
        async def scenario():
            with patch('bot.services.inbound_selection.load_server_inbounds', new=AsyncMock(return_value=self.topology())) as load:
                async with panel_sync_coordinator.try_manual() as acquired:
                    self.assertTrue(acquired)
                    result = await asyncio.create_task(apply_server_inbound_selection(1, [1], expected=expected))
                    self.assertEqual(result['status'], 'busy')
                load.assert_not_awaited()
                self.assertEqual((await apply_server_inbound_selection(1, [99], expected=expected))['status'], 'invalid')
                db.update_server(1, host='other.example')
                self.assertEqual((await apply_server_inbound_selection(1, [1], expected=expected))['status'], 'changed')
                db.update_server(1, host=expected['host'])
            with patch('bot.services.inbound_selection.load_server_inbounds', new=AsyncMock(side_effect=RuntimeError('offline'))):
                with self.assertRaises(RuntimeError):
                    await apply_server_inbound_selection(1, [1], expected=expected)
            self.assertIsNone(db.get_server_by_id(1)['selected_inbound_ids'])
            with patch('bot.services.inbound_selection.load_server_inbounds', new=AsyncMock(return_value=self.topology())), \
                    patch('bot.services.panel_sync.run_db_to_panel_sync', new=AsyncMock(side_effect=RuntimeError('sync offline'))):
                result = await apply_server_inbound_selection(1, [1], expected=expected)
                self.assertEqual(result, {'status': 'saved', 'sync_pending': True})
                self.assertEqual(db.get_server_by_id(1)['selected_inbound_ids'], '[1]')
            key_id = self.key(1)
            with connection.get_db() as conn:
                conn.execute("UPDATE vpn_keys SET panel_email='user_101_pending' WHERE id=?", (key_id,))
            with patch('bot.services.inbound_selection.load_server_inbounds', new=AsyncMock(return_value=self.topology())), \
                    patch('database.requests.get_pending_panel_identity_ids', return_value=frozenset({key_id})):
                result = await apply_server_inbound_selection(1, [2], expected=db.get_server_by_id(1))
                self.assertEqual(result, {'status': 'saved', 'sync_pending': True})
        asyncio.run(scenario())

    def test_save_reconciles_existing_and_new_clients_and_empty_never_means_all(self):
        from urllib.parse import unquote
        from bot.services import vpn_api
        from bot.services.inbound_selection import apply_server_inbound_selection
        key_id = self.key(1)
        other_key = self.key(2, server_id=2)
        with connection.get_db() as conn:
            conn.execute("UPDATE vpn_keys SET panel_email='user_101_selected' WHERE id=?", (key_id,))
            conn.execute("UPDATE vpn_keys SET panel_email='user_102_other' WHERE id=?", (other_key,))
        panel, records, writes = fixtures.PanelCredentialTests.panel(self)
        records.update({
            'user_101_selected': {'client': dict(email='user_101_selected', uuid='kept-uuid',
                password='kept-password', auth='kept-auth', subId='sub-1', enable=True), 'inboundIds': [1, 2]},
            'user_102_other': {'client': dict(email='user_102_other', subId='sub-2', enable=True), 'inboundIds': [2]},
        })
        original_request = panel._request
        async def request(method, endpoint, *, data=None, **kwargs):
            if endpoint.endswith('/detach'):
                email = unquote(endpoint.split('/')[-2])
                records[email]['inboundIds'] = sorted(set(records[email]['inboundIds']) - set(data['inboundIds']))
                writes.append((endpoint, deepcopy(data)))
                return {'success': True}
            return await original_request(method, endpoint, data=data, **kwargs)
        panel._request = AsyncMock(side_effect=request)
        panel._list_client_rows = AsyncMock(side_effect=lambda: [
            dict(record['client'], inboundIds=list(record['inboundIds'])) for record in records.values()])
        def factory(server):
            panel.server = dict(server)
            panel.selected_inbound_ids = parse_inbound_ids(server.get('selected_inbound_ids'))
            return panel
        old_client = XUIClient(db.get_server_by_id(1))
        old_client.close = AsyncMock()
        vpn_api._clients[1] = old_client
        async def scenario():
            with patch('bot.services.inbound_selection.load_server_inbounds', new=AsyncMock(return_value=self.topology())), \
                    patch.object(vpn_api, 'XUIClient', side_effect=factory):
                result = await apply_server_inbound_selection(1, [1, 3], expected=db.get_server_by_id(1))
                self.assertEqual(result, {'status': 'saved', 'sync_pending': False})
                old_client.close.assert_awaited_once()
                self.assertEqual(records['user_101_selected']['inboundIds'], [1, 3])
                self.assertEqual(records['user_102_other']['inboundIds'], [2])
                for field in ('uuid', 'password', 'auth', 'subId'):
                    self.assertEqual(records['user_101_selected']['client'][field],
                                     dict(uuid='kept-uuid', password='kept-password', auth='kept-auth', subId='sub-1')[field])
                panel._get_all_inbound_descriptors.return_value.append(build_inbound_descriptor(dict(id=4, protocol='vless')))
                created = await panel.provision_client(email='user_103_new')
                self.assertTrue(created.complete)
                self.assertEqual(records['user_103_new']['inboundIds'], [1, 3])
                db.toggle_server_active(1)
                result = await apply_server_inbound_selection(1, [], expected=db.get_server_by_id(1))
                self.assertEqual(result, {'status': 'saved', 'sync_pending': False})
                self.assertEqual(db.get_server_by_id(1)['is_active'], 0)
                self.assertEqual(records['user_101_selected']['inboundIds'], [])
                self.assertEqual(records['user_102_other']['inboundIds'], [2])
                before = len(writes)
                refused = await panel.provision_client(email='user_104_empty')
                self.assertFalse(refused.complete)
                self.assertEqual(len(writes), before)
                self.assertNotIn('user_104_empty', records)
        asyncio.run(scenario())


if __name__ == '__main__':
    unittest.main()
