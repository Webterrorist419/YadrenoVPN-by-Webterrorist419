"""Run: python -m unittest discover -s checks -p 'test_*.py' -v"""
import asyncio
from copy import deepcopy
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
import json
import logging
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import threading
import types
import unittest
from unittest.mock import AsyncMock, patch

ROOT = Path(__file__).resolve().parents[1]
config = types.ModuleType('config')
exec((ROOT / 'config.py.example').read_text(encoding='utf-8'), config.__dict__)
config.BOT_TOKEN = '123456789:TEST_TOKEN_IS_NOT_REAL_1234567890000'
config.ADMIN_IDS = [1]
sys.modules['config'] = config
logging.disable(logging.CRITICAL)

from database import connection
from database.db_server_capacity import (ServerCapacityError, filter_available_servers,
    release_server_slot, reserve_server_slot, server_capacity, set_server_user_limit)
from database.migrations import LATEST_VERSION, run_migrations
from deploy import manage


class DatabaseTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.previous = connection.DB_PATH
        connection.DB_PATH = Path(self.temporary.name) / 'database.sqlite'
        config.INSTALLATION_LANGUAGE = 'en'
        run_migrations()
        from bot.utils.user_ui_texts import load_user_ui_text_cache
        load_user_ui_text_cache()
        with connection.get_db() as conn:
            conn.executemany('INSERT INTO users(id,telegram_id) VALUES(?,?)', [(n, 100+n) for n in range(1, 21)])
            conn.executemany("INSERT INTO servers(id,name,host,port,web_base_path,login,password,is_active) VALUES(?,?,'vpn.example',443,'/','admin','test',1)", [(1, 'one'), (2, 'two')])
            conn.executemany('INSERT INTO server_groups(server_id,group_id) VALUES(?,1)', [(1,), (2,)])

    def tearDown(self):
        connection.DB_PATH = self.previous
        self.temporary.cleanup()

    def key(self, user_id, server_id=1, expiry='2099-01-01 00:00:00'):
        with connection.get_db() as conn:
            tariff = conn.execute('SELECT id FROM tariffs LIMIT 1').fetchone()[0]
            key_id = conn.execute('INSERT INTO vpn_keys(user_id,server_id,tariff_id,panel_email,sub_id,expires_at) VALUES(?,?,?,?,?,?)',
                (user_id, server_id, tariff, f'user{user_id}-{threading.get_ident()}', f'sub-{user_id}', expiry)).lastrowid
        return key_id

    def test_schema_and_repeat_migration(self):
        run_migrations()
        with connection.get_db() as conn:
            self.assertEqual(conn.execute('SELECT version FROM schema_version').fetchone()[0], LATEST_VERSION)
            self.assertEqual(conn.execute('PRAGMA foreign_key_check').fetchall(), [])
        self.assertEqual(server_capacity(1)['limit'], 0)

    def test_existing_v134_database_upgrade(self):
        from database.migrations import migration_initial, set_version
        connection.DB_PATH = Path(self.temporary.name) / 'legacy.sqlite'
        with connection.get_db() as conn:
            migration_initial(conn)
            set_version(conn, 134)
            conn.execute("INSERT INTO users(telegram_id,first_name) VALUES(900,'kept')")
            conn.execute("INSERT INTO settings(key,value) VALUES('yadreno_admin_api_key','old-secret')")
        run_migrations()
        with connection.get_db() as conn:
            self.assertEqual(conn.execute('SELECT first_name FROM users WHERE telegram_id=900').fetchone()[0], 'kept')
            self.assertEqual(conn.execute("SELECT value FROM settings WHERE key='installation_language'").fetchone()[0], 'en')
            self.assertEqual(conn.execute("SELECT value FROM settings WHERE key='yadreno_admin_api_key'").fetchone()[0], '')
            self.assertIn('max_users', [row['name'] for row in conn.execute('PRAGMA table_info(servers)')])

    def test_unique_users_full_server_and_existing_owner(self):
        set_server_user_limit(1, 1)
        self.key(1)
        self.key(1)
        self.assertEqual(server_capacity(1)['users'], 1)
        self.assertFalse(server_capacity(1, user_id=2)['available'])
        self.assertTrue(server_capacity(1, user_id=1)['available'])
        reserve_server_slot(1, 1, 'another-key')
        self.assertEqual(server_capacity(1)['users'], 1)
        self.assertEqual([s['id'] for s in filter_available_servers([{'id':1}, {'id':2}], user_id=2)], [2])
        with self.assertRaises(ServerCapacityError):
            reserve_server_slot(1, 2, 'foreign')

    def test_expired_key_frees_capacity(self):
        set_server_user_limit(1, 1)
        self.key(1, expiry='2000-01-01 00:00:00')
        self.assertTrue(server_capacity(1, user_id=2)['available'])
        reserve_server_slot(1, 2, 'new')
        self.assertFalse(server_capacity(1, user_id=3)['available'])

    def test_unlimited_and_disabled(self):
        for user in range(1, 21):
            reserve_server_slot(1, user, f'key:{user}')
        self.assertTrue(server_capacity(1)['available'])
        with connection.get_db() as conn:
            conn.execute('UPDATE servers SET is_active=0 WHERE id=1')
        with self.assertRaises(ServerCapacityError):
            reserve_server_slot(1, 1, 'retry-disabled')

    def test_limit_validation(self):
        for value in (-1, True, 2.5, '20', 10000001):
            with self.assertRaises(ValueError):
                set_server_user_limit(1, value)

    def test_full_servers_reject_new_payment_but_keep_renewal(self):
        from database.requests import is_tariff_payment_target_allowed
        with connection.get_db() as conn:
            tariff = conn.execute("INSERT INTO tariffs(name,duration_days,is_active,group_id,price_minor) VALUES('Paid',30,1,1,100)").lastrowid
        set_server_user_limit(1, 1)
        set_server_user_limit(2, 1)
        key_id = self.key(1, server_id=1)
        self.key(2, server_id=2)
        self.assertFalse(is_tariff_payment_target_allowed(user_id=3, tariff_id=tariff))
        self.assertTrue(is_tariff_payment_target_allowed(user_id=1, tariff_id=tariff))
        self.assertTrue(is_tariff_payment_target_allowed(user_id=1, tariff_id=tariff, vpn_key_id=key_id))

    def test_concurrent_last_slot(self):
        set_server_user_limit(1, 1)
        barrier = threading.Barrier(12)
        def reserve(user):
            barrier.wait()
            try:
                reserve_server_slot(1, user, f'concurrent:{user}')
                return True
            except ServerCapacityError:
                return False
        with ThreadPoolExecutor(max_workers=12) as executor:
            self.assertEqual(sum(executor.map(reserve, range(1,13))), 1)
        self.assertEqual(server_capacity(1)['users'], 1)

    def test_reservation_idempotency_and_release(self):
        set_server_user_limit(1, 1)
        reserve_server_slot(1, 1, 'key:1')
        reserve_server_slot(1, 1, 'key:1')
        self.assertEqual(server_capacity(1)['pending'], 1)
        release_server_slot(1, 'key:1')
        self.assertTrue(server_capacity(1)['available'])

    def test_russian_admin_and_english_user_pages(self):
        from localization import language, text, catalog
        self.assertEqual(language(), 'en')
        self.assertEqual(text('admin_misc.admin_main_menu_kb.1'), catalog('admin','ru')['admin_misc.admin_main_menu_kb.1'])
        from bot.keyboards.admin import admin_main_menu_kb, bot_settings_kb
        buttons = [button for row in admin_main_menu_kb().inline_keyboard + bot_settings_kb().inline_keyboard for button in row]
        forbidden = ('admin_yadreno', 'admin_extensions', 'admin_update_bot')
        self.assertFalse(any((button.callback_data or '').startswith(forbidden) for button in buttons))
        with connection.get_db() as conn:
            self.assertEqual(conn.execute("SELECT text_default FROM pages WHERE page_key='main'").fetchone()[0], catalog('seed','en')['page.main.text'])

    def test_owner_scoped_subscription_url_and_direct_button(self):
        from bot.utils.page_placeholder_context import enrich_page_placeholder_context
        from bot.utils.action_registry import _resolve_key_show_subscription
        key_id = self.key(1)
        context = {'key_id': key_id, 'telegram_id': 101, 'key_active': True, 'is_unconfigured': False, 'traffic_exhausted': False}
        with patch('bot.services.vpn_api.get_subscription_url_for_key', new=AsyncMock(return_value='https://sub.example/token')) as resolver:
            enriched = asyncio.run(enrich_page_placeholder_context('key_details', {}, context))
            self.assertEqual(_resolve_key_show_subscription(enriched), {'url': 'https://sub.example/token'})
            foreign = asyncio.run(enrich_page_placeholder_context('key_details', {}, {**context, 'telegram_id':102, 'subscription_url':'https://evil.example'}))
            self.assertIsNone(_resolve_key_show_subscription(foreign))
            self.assertEqual(resolver.await_count, 1)

    def test_key_details_renders_each_owners_actual_panel_subscription_url(self):
        from bot.handlers.user.keys import show_key_details
        from bot.services.panels.xui import XUIClient
        from bot.utils.page_renderer import prepare_page_render
        from localization import seed_text
        panel = XUIClient({'id': 1, 'host': 'vpn.example', 'port': 443})
        label = seed_text('page.key_details.button.btn_key_show_subscription', 'en')
        target = types.SimpleNamespace(chat=types.SimpleNamespace(id=101, type='private'))
        payloads = []

        async def render(target, **kwargs):
            kwargs.pop('force_new', None)
            payloads.append(await prepare_page_render(target, **kwargs))

        with patch.object(panel, 'get_panel_settings', new=AsyncMock(return_value={
            'subEnable': True, 'subURI': 'https://subscriptions.example/sub/',
        })), patch('bot.services.vpn_api.get_client', new=AsyncMock(return_value=panel)), \
                patch('bot.utils.page_renderer.render_page', new=render):
            for user_id in (1, 2):
                key_id = self.key(user_id)
                asyncio.run(show_key_details(100 + user_id, key_id, target))

        for user_id, payload in enumerate(payloads, start=1):
            buttons = [button for row in payload.reply_markup.inline_keyboard for button in row]
            button = next(button for button in buttons if button.text == label)
            self.assertEqual(button.url, f'https://subscriptions.example/sub/sub-{user_id}')
            self.assertIsNone(button.callback_data)

    def test_key_details_keeps_subscription_button_when_panel_url_is_unavailable(self):
        from bot.handlers.user.keys import show_key_details
        from bot.utils.page_renderer import prepare_page_render
        from localization import seed_text
        key_id = self.key(1)
        label = seed_text('page.key_details.button.btn_key_show_subscription', 'en')
        target = types.SimpleNamespace(chat=types.SimpleNamespace(id=101, type='private'))
        payloads = []

        async def render(target, **kwargs):
            kwargs.pop('force_new', None)
            payloads.append(await prepare_page_render(target, **kwargs))

        for value in (None, '', 'javascript:alert(1)'):
            with self.subTest(url=value), \
                    patch('bot.services.vpn_api.get_subscription_url_for_key', new=AsyncMock(return_value=value)), \
                    patch('bot.utils.page_renderer.render_page', new=render):
                asyncio.run(show_key_details(101, key_id, target))
                buttons = [button for row in payloads[-1].reply_markup.inline_keyboard for button in row]
                button = next((button for button in buttons if button.text == label), None)
                self.assertIsNotNone(button, 'Panel URL failure must not remove Show subscription')
                self.assertEqual(button.callback_data, f'key_show:{key_id}')
                self.assertIsNone(button.url)

    def test_admin_subscription_button_remains_available_without_panel_url(self):
        from bot.keyboards.admin_users import key_view_kb
        for value in (None, '', 'javascript:alert(1)'):
            with self.subTest(url=value):
                keyboard = key_view_kb(17, 101, show_subscription=True, subscription_url=value)
                button = keyboard.inline_keyboard[0][0]
                self.assertEqual(button.callback_data, 'admin_key_show:17')
                self.assertIsNone(button.url)
        keyboard = key_view_kb(17, 101, show_subscription=True,
                               subscription_url='https://subscriptions.example/sub/user-token')
        self.assertEqual(keyboard.inline_keyboard[0][0].url,
                         'https://subscriptions.example/sub/user-token')

    def test_subscription_retry_uses_the_owned_url_and_current_button_label(self):
        from bot.handlers.user.keys import key_show_handler
        key_id = self.key(1)
        with connection.get_db() as conn:
            conn.execute("UPDATE pages SET buttons_custom=? WHERE page_key='key_details'", (
                json.dumps([{'id': 'btn_key_show_subscription', 'label': 'Open my VPN'}]),
            ))
        callback = types.SimpleNamespace(data=f'key_show:{key_id}',
            from_user=types.SimpleNamespace(id=101),
            message=types.SimpleNamespace(answer=AsyncMock()), answer=AsyncMock())
        with patch('bot.services.vpn_api.get_subscription_url_for_key',
                   new=AsyncMock(return_value='https://sub.example/owner-token')) as resolver:
            asyncio.run(key_show_handler(callback))
        self.assertEqual(resolver.await_args.args[0]['user_id'], 1)
        keyboard = callback.message.answer.await_args.kwargs['reply_markup']
        self.assertEqual(keyboard.inline_keyboard[0][0].text, 'Open my VPN')
        self.assertEqual(keyboard.inline_keyboard[0][0].url, 'https://sub.example/owner-token')
        self.assertIsNone(keyboard.inline_keyboard[0][0].callback_data)
        callback.answer.assert_awaited_once()

    def test_subscription_retry_keeps_the_key_card_and_rejects_another_owner(self):
        from bot.handlers.user.keys import key_show_handler
        key_id = self.key(1)
        callback = types.SimpleNamespace(data=f'key_show:{key_id}',
            from_user=types.SimpleNamespace(id=101),
            message=types.SimpleNamespace(answer=AsyncMock()), answer=AsyncMock())
        with patch('bot.services.vpn_api.get_subscription_url_for_key', new=AsyncMock(return_value=None)), \
                patch('bot.handlers.user.keys._render_key_action_page', new=AsyncMock()) as render:
            asyncio.run(key_show_handler(callback))
            self.assertEqual(render.await_args.args[1], 'key_operation_failed')
            self.assertTrue(render.await_args.kwargs['force_new'])
            callback.message.answer.assert_not_awaited()
        callback.from_user.id = 102
        with patch('bot.services.vpn_api.get_subscription_url_for_key', new=AsyncMock()) as resolver, \
                patch('bot.handlers.user.keys._render_key_action_page', new=AsyncMock()) as render:
            asyncio.run(key_show_handler(callback))
            self.assertEqual(render.await_args.args[1], 'key_not_found')
            resolver.assert_not_awaited()

    def test_replaced_key_shows_new_owned_subscription_button_without_qr(self):
        from bot.handlers.user.keys import _key_replace_execute_locked
        from bot.services.panels.xui import XUIClient
        from localization import seed_text

        panel = XUIClient({'id': 2, 'host': 'new-panel.example', 'port': 443})
        for user_id in (1, 2):
            with self.subTest(user_id=user_id):
                key_id = self.key(user_id)
                telegram_id = 100 + user_id
                message = types.SimpleNamespace(chat=types.SimpleNamespace(id=telegram_id, type='private'))
                original_message = types.SimpleNamespace(chat=message.chat)
                callback = types.SimpleNamespace(message=original_message,
                    from_user=types.SimpleNamespace(id=telegram_id))
                state = types.SimpleNamespace(get_data=AsyncMock(return_value={
                    'replace_key_id': key_id, 'replace_server_id': 2,
                    'replace_operation_key': f'reissue-{user_id}', 'replace_operation_kind': 'replace',
                }), clear=AsyncMock())

                async def replace(actor, kind, inputs, operation_key, **kwargs):
                    self.assertEqual(actor.account_id, user_id)
                    self.assertEqual(inputs, {'key_id': key_id, 'server_id': 2})
                    with connection.get_db() as conn:
                        conn.execute('UPDATE vpn_keys SET server_id=2,sub_id=? WHERE id=? AND user_id=?',
                                     (f'reissued-{user_id}', key_id, user_id))

                with patch('core.key_operations.mutate_key', new=replace), \
                        patch('bot.handlers.user.keys._render_key_action_page', new=AsyncMock(return_value=message)), \
                        patch('bot.services.vpn_api.get_client', new=AsyncMock(return_value=panel)) as get_panel, \
                        patch.object(panel, 'get_panel_settings', new=AsyncMock(return_value={
                            'subEnable': True, 'subURI': 'https://new-subscriptions.example/sub/',
                        })), \
                        patch('bot.utils.text.safe_edit_or_send', new=AsyncMock(return_value=message)) as deliver, \
                        patch('bot.utils.key_sender.send_key_with_qr', new=AsyncMock()) as send_qr, \
                        patch('bot.handlers.user.subscription_hosts.offer_default_subscription_host', new=AsyncMock()):
                    asyncio.run(_key_replace_execute_locked(callback, state))

                get_panel.assert_awaited_once_with(2)
                deliver.assert_awaited_once()
                send_qr.assert_not_awaited()
                self.assertIs(deliver.await_args.args[0], message)
                self.assertIsNone(deliver.await_args.kwargs['media'])
                self.assertIsNone(deliver.await_args.kwargs['media_type'])
                self.assertNotIn('https://', deliver.await_args.args[1])
                button = deliver.await_args.kwargs['reply_markup'].inline_keyboard[0][0]
                self.assertEqual(button.text, seed_text('page.key_details.button.btn_key_show_subscription', 'en'))
                self.assertEqual(button.url, f'https://new-subscriptions.example/sub/reissued-{user_id}')
                self.assertIsNone(button.callback_data)
                self.assertIsNone(button.web_app)
                state.clear.assert_awaited_once()

    def test_key_delivery_does_not_send_an_invalid_panel_url(self):
        from bot.utils.key_sender import send_key_with_qr
        key_id = self.key(1)
        from database.requests import get_key_details_for_user
        key = get_key_details_for_user(key_id, 101)
        with patch('bot.services.vpn_api.get_subscription_url_for_key',
                   new=AsyncMock(return_value='javascript:alert(1)')), \
                patch('bot.utils.key_sender._send_error', new=AsyncMock()) as error, \
                patch('bot.utils.key_sender.render_key_delivery_page', new=AsyncMock()) as render:
            asyncio.run(send_key_with_qr(types.SimpleNamespace(), key, is_new=True))
        error.assert_awaited_once()
        render.assert_not_awaited()

    def test_capacity_guard_retains_uncertain_failure(self):
        from bot.services.server_capacity import capacity_guard
        setup = types.SimpleNamespace(server_id=1, internal_user_id=1, key_id=500)
        @capacity_guard
        async def fail(value):
            raise RuntimeError('panel disconnected after request')
        with self.assertRaises(RuntimeError):
            asyncio.run(fail(setup))
        self.assertEqual(server_capacity(1)['pending'], 1)
        @capacity_guard
        async def retry(value):
            self.key(1)
            return 'ready'
        self.assertEqual(asyncio.run(retry(setup)), 'ready')
        self.assertEqual(server_capacity(1)['pending'], 0)
        self.assertEqual(server_capacity(1)['users'], 1)

    def test_routes_have_no_remote_editor(self):
        from web_api.app import create_app
        from web_api.settings import WebSettings
        paths = {route.resource.canonical for route in create_app(WebSettings(False, 19000, '')).router.routes()}
        self.assertFalse(any('/editor' in path for path in paths))


class AdministrationTests(unittest.TestCase):
    setUp = DatabaseTests.setUp
    tearDown = DatabaseTests.tearDown
    key = DatabaseTests.key

    def payment(self, user_id, key_id=None, tariff_id=None, order_id=None):
        order_id = order_id or f'admin-test-{user_id}-{key_id}'
        with connection.get_db() as conn:
            conn.execute('''INSERT INTO payments(user_id,vpn_key_id,tariff_id,order_id,purpose,status,
                fulfillment_status) VALUES(?,?,?,?, 'new_key','paid','fulfilled')''',
                (user_id, key_id, tariff_id, order_id))
            conn.execute("INSERT INTO payment_order_terms(order_id,version,source,tariff_json) VALUES(?,1,'telegram','{}')", (order_id,))
        return order_id

    def state(self):
        from aiogram.fsm.context import FSMContext
        from aiogram.fsm.storage.base import StorageKey
        from aiogram.fsm.storage.memory import MemoryStorage
        return FSMContext(MemoryStorage(), StorageKey(bot_id=1, chat_id=1, user_id=1))

    def callback(self, data, actor=1):
        return types.SimpleNamespace(data=data, from_user=types.SimpleNamespace(id=actor),
            message=types.SimpleNamespace(chat=types.SimpleNamespace(id=1, type='private')),
            answer=AsyncMock())

    def test_v135_upgrade_keeps_existing_accounts_and_tariffs(self):
        from database.migrations import migration_initial, migration_135, set_version
        connection.DB_PATH = Path(self.temporary.name) / 'v135.sqlite'
        with connection.get_db() as conn:
            migration_initial(conn)
            migration_135(conn)
            set_version(conn, 135)
            conn.execute("INSERT INTO users(telegram_id,first_name) VALUES(90909,'kept')")
            tariff_id = conn.execute('SELECT id FROM tariffs LIMIT 1').fetchone()[0]
        run_migrations()
        run_migrations()
        with connection.get_db() as conn:
            user = conn.execute('SELECT * FROM users WHERE telegram_id=90909').fetchone()
            self.assertEqual((user['first_name'], user['deletion_pending']), ('kept', 0))
            self.assertEqual(conn.execute('SELECT is_deleted FROM tariffs WHERE id=?', (tariff_id,)).fetchone()[0], 0)
            self.assertEqual(conn.execute('PRAGMA foreign_key_check').fetchall(), [])

    def test_tariff_deletion_removes_it_from_catalogs_and_keeps_keys_and_orders(self):
        from database import requests as db
        tariff_id = db.add_tariff('Delete me', 30, price_minor=5000, traffic_limit_gb=10)
        key_id = self.key(1)
        with connection.get_db() as conn:
            conn.execute('UPDATE vpn_keys SET tariff_id=? WHERE id=?', (tariff_id, key_id))
            conn.execute('INSERT INTO trial_offers(tariff_id,is_primary,is_enabled) VALUES(?,0,1)', (tariff_id,))
        order_id = self.payment(1, key_id, tariff_id)
        self.assertTrue(db.delete_tariff(tariff_id))
        self.assertFalse(db.delete_tariff(tariff_id))
        self.assertNotIn(tariff_id, [t['id'] for t in db.get_all_tariffs(include_hidden=True, include_system=True)])
        self.assertNotIn(tariff_id, [t['id'] for t in db.get_tariffs_by_group(1, include_hidden=True)])
        self.assertEqual(db.get_tariff_by_id(tariff_id)['is_deleted'], 1)
        self.assertIsNone(db.toggle_tariff_active(tariff_id))
        self.assertFalse(db.update_tariff(tariff_id, is_active=1))
        with connection.get_db() as conn:
            self.assertEqual(conn.execute('SELECT tariff_id FROM vpn_keys WHERE id=?', (key_id,)).fetchone()[0], tariff_id)
            self.assertEqual(conn.execute('SELECT tariff_id FROM payments WHERE order_id=?', (order_id,)).fetchone()[0], tariff_id)
            self.assertIsNotNone(conn.execute('SELECT * FROM payment_order_terms WHERE order_id=?', (order_id,)).fetchone())
            self.assertEqual(conn.execute('SELECT is_enabled FROM trial_offers WHERE tariff_id=?', (tariff_id,)).fetchone()[0], 0)
            self.assertEqual(conn.execute('PRAGMA foreign_key_check').fetchall(), [])

    def test_failed_upgrade_rolls_back_both_schema_changes(self):
        from database.migrations import migration_initial, migration_135, set_version
        connection.DB_PATH = Path(self.temporary.name) / 'failed-upgrade.sqlite'
        with connection.get_db() as conn:
            migration_initial(conn)
            migration_135(conn)
            set_version(conn, 135)
            conn.execute('ALTER TABLE users ADD COLUMN deletion_pending INTEGER NOT NULL DEFAULT 0')
        with self.assertRaises(sqlite3.OperationalError):
            run_migrations()
        with connection.get_db() as conn:
            self.assertNotIn('is_deleted', [row['name'] for row in conn.execute('PRAGMA table_info(tariffs)')])
            self.assertEqual(conn.execute('SELECT version FROM schema_version').fetchone()[0], 135)

    def test_system_tariff_cannot_be_deleted(self):
        from database import requests as db
        tariff = db.ensure_admin_custom_tariff(1)
        self.assertFalse(db.delete_tariff(tariff['id']))
        self.assertEqual(db.get_tariff_by_id(tariff['id'])['is_deleted'], 0)

    def test_tariff_delete_button_requires_current_admin_confirmation(self):
        from database import requests as db
        from bot.handlers.admin import tariffs
        from bot.keyboards.admin_tariffs import tariff_view_kb
        tariff_id = db.add_tariff('Confirm me', 30, price_minor=100)
        keyboard = tariff_view_kb(tariff_id, True)
        self.assertIn(f'admin_tariff_delete:{tariff_id}', [b.callback_data for row in keyboard.inline_keyboard for b in row])
        state = self.state()
        async def scenario():
            with patch.object(tariffs, 'safe_edit_or_send', new=AsyncMock()):
                request = self.callback(f'admin_tariff_delete:{tariff_id}')
                await tariffs.request_tariff_deletion(request, state)
                self.assertEqual(db.get_tariff_by_id(tariff_id)['is_deleted'], 0)
                await tariffs.confirm_tariff_deletion(self.callback(f'admin_tariff_delete_confirm:{tariff_id}', actor=999), state)
                self.assertEqual(db.get_tariff_by_id(tariff_id)['is_deleted'], 0)
                await tariffs.confirm_tariff_deletion(self.callback(f'admin_tariff_delete_confirm:{tariff_id + 1}'), state)
                self.assertEqual(db.get_tariff_by_id(tariff_id)['is_deleted'], 0)
                await tariffs.confirm_tariff_deletion(self.callback(f'admin_tariff_delete_confirm:{tariff_id}'), state)
                self.assertEqual(db.get_tariff_by_id(tariff_id)['is_deleted'], 1)
        asyncio.run(scenario())

    def test_add_user_validates_ids_and_does_not_change_existing_profiles(self):
        from database import requests as db
        from bot.services.user_administration import add_user_as_admin, UserAdministrationError
        with connection.get_db() as conn:
            conn.execute("UPDATE users SET username='kept',personal_balance=1200 WHERE id=1")
        existing, created = add_user_as_admin(101, admin_telegram_id=1, username='replacement')
        self.assertFalse(created)
        self.assertEqual((existing['id'], existing['username'], existing['personal_balance']), (1, 'kept', 1200))
        for value in (0, -1, True, '123', 1.5, 2 ** 52):
            with self.subTest(value=value), self.assertRaises(UserAdministrationError):
                add_user_as_admin(value, admin_telegram_id=1)
        with self.assertRaises(UserAdministrationError):
            add_user_as_admin(777777, admin_telegram_id=999)
        user, created = add_user_as_admin(777777, admin_telegram_id=1, first_name='New')
        self.assertTrue(created)
        self.assertEqual((user['telegram_id'], user['first_name']), (777777, 'New'))
        self.assertIsNotNone(db.get_user_by_telegram_id(777777))
        self.assertFalse(add_user_as_admin(777777, admin_telegram_id=1)[1])

    def test_user_add_dialog_opens_from_menu_and_creates_only_after_confirmation(self):
        from database import requests as db
        from bot.handlers.admin import users_accounts
        from bot.keyboards.admin_users import users_menu_kb
        self.assertIn('admin_users_add', [b.callback_data for row in users_menu_kb({}).inline_keyboard for b in row])
        state = self.state()
        message = types.SimpleNamespace(from_user=types.SimpleNamespace(id=1), text='777888', contact=None, users_shared=None)
        async def scenario():
            with patch.object(users_accounts, 'safe_edit_or_send', new=AsyncMock()):
                await users_accounts.start_add_user(self.callback('admin_users_add'), state)
                await users_accounts.receive_new_user(message, state)
                self.assertIsNone(db.get_user_by_telegram_id(777888))
                await users_accounts.confirm_add_user(self.callback('admin_user_create_confirm'), state)
                self.assertIsNotNone(db.get_user_by_telegram_id(777888))
                stale = self.callback('admin_user_create_confirm')
                await users_accounts.confirm_add_user(stale, state)
                stale.answer.assert_awaited_once()
        asyncio.run(scenario())

    def test_user_deletion_clears_dependencies_and_preserves_other_accounts(self):
        from database import requests as db
        from bot.services.user_administration import delete_account_as_admin
        owned_key, other_key = self.key(1), self.key(2)
        own_order = self.payment(1, owned_key)
        other_order = self.payment(2, other_key)
        with connection.get_db() as conn:
            conn.execute("UPDATE vpn_keys SET panel_email='user_101_owned' WHERE id=?", (owned_key,))
            conn.execute('UPDATE users SET referred_by=1 WHERE id=2')
            conn.execute("INSERT INTO account_credentials(user_id,phone,password_hash,updated_at) VALUES(1,'+79990000001','test',1)")
            conn.execute("INSERT INTO account_sessions(token_hash,csrf_hash,user_id,source,credential_version,created_at,authenticated_at,expires_at) VALUES('session1','csrf',1,'site',1,1,1,9999999999)")
            conn.execute("INSERT INTO account_link_requests(token_hash,user_id,session_hash,created_at,expires_at,target_user_id) VALUES('link1',1,'session1',1,9999999999,2)")
            conn.execute("INSERT INTO account_operations(id,user_id,kind,idempotency_key,fingerprint,request_json,order_id,created_at) VALUES('op1',1,'test','one','fp','{}',?,1)", (own_order,))
            conn.execute("INSERT INTO payment_offers(id,user_id,payload_json,quote_json,created_at,expires_at,order_id) VALUES('offer1',1,'{}','{}',1,9999999999,?)", (own_order,))
            conn.execute("INSERT INTO key_entitlements(key_id,order_id,tariff_json) VALUES(?,?,'{}')", (owned_key, own_order))
            conn.execute("INSERT INTO notification_log(vpn_key_id,sent_at) VALUES(?,'2026-01-01')", (owned_key,))
            conn.execute("INSERT INTO subscription_bindings(host_key_id,component_key_id,managed_token) VALUES(?,?,'binding1')", (other_key, owned_key))
            conn.execute('INSERT INTO referral_stats(referrer_id,referral_id,level) VALUES(2,1,1)')
            conn.execute("INSERT INTO support_threads(user_id,initiator_type) VALUES(1,'user')")
        panel = types.SimpleNamespace(delete_client=AsyncMock(return_value=True))
        with patch('bot.services.user_administration.get_client', new=AsyncMock(return_value=panel)), \
                patch('bot.services.subscription_composition.schedule_subscription_host_reconciles') as schedule:
            self.assertTrue(asyncio.run(delete_account_as_admin(1, admin_telegram_id=1)))
            panel.delete_client.assert_awaited_once_with('user_101_owned')
            schedule.assert_called_once_with(host_key_ids=(other_key,))
        self.assertIsNone(db.get_user_by_id(1))
        self.assertIsNone(db.get_vpn_key_by_id(owned_key))
        self.assertIsNotNone(db.get_vpn_key_by_id(other_key))
        with connection.get_db() as conn:
            self.assertIsNone(conn.execute('SELECT * FROM payments WHERE order_id=?', (own_order,)).fetchone())
            self.assertIsNotNone(conn.execute('SELECT * FROM payments WHERE order_id=?', (other_order,)).fetchone())
            self.assertIsNone(conn.execute('SELECT referred_by FROM users WHERE id=2').fetchone()[0])
            self.assertEqual(conn.execute('SELECT COUNT(*) FROM account_credentials WHERE user_id=1').fetchone()[0], 0)
            self.assertEqual(conn.execute('SELECT COUNT(*) FROM account_sessions WHERE user_id=1').fetchone()[0], 0)
            self.assertEqual(conn.execute('SELECT COUNT(*) FROM support_threads WHERE user_id=1').fetchone()[0], 0)
            self.assertEqual(conn.execute('SELECT COUNT(*) FROM subscription_bindings').fetchone()[0], 0)
            self.assertEqual(conn.execute('PRAGMA foreign_key_check').fetchall(), [])

    def test_failed_panel_cleanup_keeps_a_blocked_account_and_can_be_retried(self):
        from database import requests as db
        from bot.services.user_administration import delete_account_as_admin, UserAdministrationError
        key_id = self.key(1)
        with connection.get_db() as conn:
            conn.execute("UPDATE vpn_keys SET panel_email='user_101_retry' WHERE id=?", (key_id,))
        panel = types.SimpleNamespace(delete_client=AsyncMock(return_value=False))
        with patch('bot.services.user_administration.get_client', new=AsyncMock(return_value=panel)):
            with self.assertRaisesRegex(UserAdministrationError, 'panel_cleanup_pending'):
                asyncio.run(delete_account_as_admin(1, admin_telegram_id=1))
            user = db.get_user_by_id(1)
            self.assertEqual((user['is_banned'], user['deletion_pending']), (1, 1))
            self.assertIsNotNone(db.get_vpn_key_by_id(key_id))
            self.assertIsNone(db.toggle_account_ban(1))
            panel.delete_client.return_value = True
            self.assertTrue(asyncio.run(delete_account_as_admin(1, admin_telegram_id=1)))
        self.assertIsNone(db.get_user_by_id(1))

    def test_merged_aliases_are_removed_with_their_account(self):
        from database import requests as db
        from bot.services.user_administration import delete_account_as_admin
        self.key(3)
        self.payment(3, order_id='merged-order')
        with connection.get_db() as conn:
            conn.execute('UPDATE users SET merged_into_user_id=1 WHERE id=3')
        self.assertTrue(asyncio.run(delete_account_as_admin(1, admin_telegram_id=1)))
        with connection.get_db() as conn:
            self.assertEqual(conn.execute('SELECT COUNT(*) FROM users WHERE id IN (1,3)').fetchone()[0], 0)
            self.assertEqual(conn.execute('SELECT COUNT(*) FROM vpn_keys WHERE user_id=3').fetchone()[0], 0)
            self.assertEqual(conn.execute('PRAGMA foreign_key_check').fetchall(), [])
        self.assertIsNotNone(db.get_user_by_id(2))

    def test_deletion_protects_admins_and_rejects_non_admins(self):
        from database import requests as db
        from bot.services.user_administration import add_user_as_admin, delete_account_as_admin, UserAdministrationError
        admin, _ = add_user_as_admin(1, admin_telegram_id=1)
        with self.assertRaisesRegex(UserAdministrationError, 'admin_protected'):
            asyncio.run(delete_account_as_admin(admin['id'], admin_telegram_id=1))
        with self.assertRaisesRegex(UserAdministrationError, 'forbidden'):
            asyncio.run(delete_account_as_admin(1, admin_telegram_id=999))
        self.assertEqual(db.get_user_by_id(1)['deletion_pending'], 0)
        self.assertIsNotNone(db.get_user_by_id(admin['id']))

    def test_final_deletion_refuses_new_bindings_created_during_cleanup(self):
        from database import requests as db
        snapshot = db.begin_user_deletion(1)
        key_id = self.key(1)
        with self.assertRaises(ValueError):
            db.finish_user_deletion(1, snapshot)
        self.assertIsNotNone(db.get_user_by_id(1))
        self.assertIsNotNone(db.get_vpn_key_by_id(key_id))

    def test_user_deletion_dialog_requires_the_matching_confirmation(self):
        from database import requests as db
        from bot.handlers.admin import users_accounts
        from bot.keyboards.admin_users import user_view_kb, account_read_kb
        self.assertIn('admin_user_delete:101', [b.callback_data for row in user_view_kb(101, [], False).inline_keyboard for b in row])
        self.assertIn('admin_user_delete:account_1', [b.callback_data for row in account_read_kb(1, []).inline_keyboard for b in row])
        state = self.state()
        async def scenario():
            with patch.object(users_accounts, 'safe_edit_or_send', new=AsyncMock()), \
                    patch('bot.handlers.admin.users_list._show_users_menu', new=AsyncMock()), \
                    patch.object(users_accounts, 'delete_account_as_admin', new=AsyncMock(return_value=True)) as delete:
                await users_accounts.request_user_deletion(self.callback('admin_user_delete:101'), state)
                delete.assert_not_awaited()
                await users_accounts.confirm_user_deletion(self.callback('admin_user_delete_confirm:2'), state)
                await users_accounts.confirm_user_deletion(self.callback('admin_user_delete_confirm:1', actor=999), state)
                delete.assert_not_awaited()
                self.assertIsNotNone(db.get_user_by_id(1))
                await users_accounts.confirm_user_deletion(self.callback('admin_user_delete_confirm:1'), state)
                delete.assert_awaited_once_with(1, admin_telegram_id=1)
        asyncio.run(scenario())


class PanelCredentialTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        guard = patch('database.requests.assert_panel_identity_ready')
        guard.start()
        self.addCleanup(guard.stop)

    def panel(self, version='3.7.0', add_error=None):
        from bot.services.panels.base import build_inbound_descriptor
        from bot.services.panels.xui import XUIClient

        panel = XUIClient({'id': 1, 'host': 'vpn.example', 'port': 443,
                           'panel_version': version})
        panel._get_all_inbound_descriptors = AsyncMock(return_value=[
            build_inbound_descriptor({'id': index, 'protocol': protocol})
            for index, protocol in enumerate(('vless', 'trojan', 'hysteria'), 1)
        ])
        panel._sleep_before_retry = AsyncMock()
        records, writes = {}, []

        async def request(method, endpoint, *, data=None, **kwargs):
            from urllib.parse import unquote
            nonlocal add_error

            if method == 'GET' and endpoint.startswith('/panel/api/clients/get/'):
                email = unquote(endpoint.rsplit('/', 1)[1])
                return {'obj': deepcopy(records.get(email))}
            writes.append((endpoint, deepcopy(data)))
            if endpoint == '/panel/api/clients/add':
                if add_error is not None:
                    error, add_error = add_error, None
                    raise error
                email = data['client']['email']
                self.assertNotIn(email, records)
                # The panel fills only the first inbound's protocol credentials.
                # A VLESS-first creation therefore leaves these two fields empty.
                records[email] = {'client': {
                    'uuid': '11111111-1111-4111-8111-111111111111',
                    'password': '', 'auth': '', **deepcopy(data['client']),
                }, 'inboundIds': list(data['inboundIds'])}
            elif endpoint.endswith('/attach'):
                email = unquote(endpoint.split('/')[-2])
                record = records[email]
                record['inboundIds'] = sorted(set(record['inboundIds']) | set(data['inboundIds']))
            elif endpoint.startswith('/panel/api/clients/update/'):
                records[data['email']]['client'].update(deepcopy(data))
            else:
                self.fail(f'Unexpected panel request: {method} {endpoint}')
            return {'success': True}

        panel._request = AsyncMock(side_effect=request)
        return panel, records, writes

    async def test_creation_populates_both_credentials_for_every_client(self):
        for version in ('3.3.0', '3.7.0'):
            with self.subTest(version=version):
                panel, records, writes = self.panel(version)
                credentials = []
                for email in ('first-client', 'second-client'):
                    result = await panel.provision_client(email=email)
                    self.assertTrue(result.complete)
                    self.assertEqual(result.attached_inbound_ids, {1, 2, 3})
                    record = records[email]['client']
                    for field in ('password', 'auth'):
                        self.assertGreaterEqual(len(record[field]), 16)
                        self.assertEqual(result.snapshot.get_client(email).client[field], record[field])
                    self.assertNotEqual(record['password'], record['auth'])
                    credentials.extend((record['password'], record['auth']))
                self.assertEqual(len(set(credentials)), 4)
                for endpoint, data in writes:
                    if endpoint == '/panel/api/clients/add':
                        created = data['client']
                        for field in ('password', 'auth'):
                            self.assertEqual(created[field], records[created['email']]['client'][field])

    async def test_creation_reuses_credentials_after_timeout_or_first_inbound_rejection(self):
        from bot.services.panels.base import PanelErrorKind, PanelRejectedError, PanelRequestError
        for error in (
            PanelRequestError(PanelErrorKind.TIMEOUT, endpoint='/panel/api/clients/add'),
            PanelRejectedError(endpoint='/panel/api/clients/add'),
        ):
            with self.subTest(kind=error.kind):
                panel, records, writes = self.panel(add_error=error)
                result = await panel.provision_client(email='retry-client')
                self.assertTrue(result.complete)
                attempts = [data['client'] for endpoint, data in writes
                            if endpoint == '/panel/api/clients/add']
                self.assertEqual(len(attempts), 2)
                for field in ('password', 'auth'):
                    self.assertTrue(attempts[0].get(field))
                    self.assertEqual(attempts[0][field], attempts[1][field])
                    self.assertEqual(attempts[0][field], records['retry-client']['client'][field])

    async def test_reprovisioning_and_limit_updates_preserve_existing_credentials(self):
        panel, records, writes = self.panel()
        records['existing-client'] = {
            'client': {'email': 'existing-client', 'uuid': 'preserved-uuid',
                       'password': 'preserved-password', 'auth': 'preserved-hysteria-auth',
                       'subId': 'preserved-subscription', 'limitHwid': 0},
            'inboundIds': [1],
        }
        for _ in range(2):
            result = await panel.provision_client(email='existing-client', total_gb=5)
            self.assertTrue(result.complete)
            self.assertEqual(result.sub_id, 'preserved-subscription')
        self.assertTrue(await panel.update_client_full(email='existing-client', limit_ip=2))
        self.assertFalse(any(endpoint == '/panel/api/clients/add' for endpoint, _ in writes))
        for endpoint, data in writes:
            if endpoint.startswith('/panel/api/clients/update/'):
                self.assertEqual(data['password'], 'preserved-password')
                self.assertEqual(data['auth'], 'preserved-hysteria-auth')
        self.assertEqual(records['existing-client']['client']['limitIp'], 2)


class ManagerTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.folder = Path(self.temporary.name)
        self.patch = patch.object(manage, 'ROOT', self.folder / 'instances')
        self.patch.start()
        manage.ROOT.mkdir()

    def tearDown(self):
        self.patch.stop()
        self.temporary.cleanup()

    def test_name_and_domain_injection_rejected(self):
        for value in ('../etc', '/root', 'bot;reboot', 'bot\nUser=root', '-evil', 'A', ''):
            with self.assertRaises(ValueError):
                manage.name(value)
        for value in ('a.example;reboot', 'a.example\nssl_certificate /root/key;', 'https://a.example', 'a.example/path', '127.0.0.1'):
            with self.assertRaises(ValueError):
                manage.domain(value)
        self.assertEqual(manage.domain('Bot.Example.com'), 'bot.example.com')

    @unittest.skipIf(sys.platform == 'win32', 'Linux symlink permissions')
    def test_source_links_rejected(self):
        source = self.folder / 'source'
        source.mkdir()
        (source / 'bad').symlink_to('/etc/passwd')
        with self.assertRaises(ValueError):
            manage.copy_tree(source, self.folder / 'target')

    def test_config_parser_does_not_execute_code(self):
        config_path = self.folder / 'config.py'
        config_path.write_text("raise RuntimeError('do not run')\nBOT_TOKEN='local'\nADMIN_IDS=[1]\n")
        self.assertEqual(manage.config_values(config_path)['BOT_TOKEN'], 'local')

    def test_missing_ensurepip_installs_system_venv(self):
        results = [subprocess.CompletedProcess([],1), subprocess.CompletedProcess([],0),
                   subprocess.CompletedProcess([],0), subprocess.CompletedProcess([],0)]
        with patch.object(manage, 'run', side_effect=results) as execute, \
             patch.object(manage.shutil, 'which', side_effect=lambda item:'/usr/bin/'+item):
            self.assertTrue(manage.ensure_venv_support())
        calls = [call.args[0] for call in execute.call_args_list]
        self.assertIn(['apt-get','update'], calls)
        self.assertIn(['apt-get','install','-y','python3-venv','python3-pip'], calls)
        self.assertEqual(execute.call_args_list[0].kwargs['cwd'], '/')

    def test_available_ensurepip_skips_package_changes(self):
        with patch.object(manage,'run',return_value=subprocess.CompletedProcess([],0)) as execute, \
             patch.object(manage.shutil,'which',return_value='/usr/bin/python3'):
            self.assertTrue(manage.ensure_venv_support())
        self.assertEqual(execute.call_count,1)

    def test_run_finds_nginx_when_sbin_is_missing_from_path(self):
        def locate(command, *, path=None):
            return '/usr/sbin/nginx' if command == 'nginx' and path is not None else None
        with patch.object(manage.shutil, 'which', side_effect=locate), \
                patch.object(manage.subprocess, 'run') as execute:
            manage.run(['nginx', '-t'])
        self.assertEqual(execute.call_args.args[0], ['/usr/sbin/nginx', '-t'])

    def test_missing_web_dependencies_are_installed_and_verified(self):
        available = {'openssl', 'apt-get'}
        def locate(command):
            return '/usr/bin/' + command if command in available else None
        def execute(arguments, **kwargs):
            if arguments[:3] == ['apt-get', 'install', '-y']:
                available.update(arguments[3:])
            return subprocess.CompletedProcess(arguments, 0)
        with patch.object(manage, 'system_command', side_effect=locate), \
                patch.object(manage, 'run', side_effect=execute) as commands:
            manage.ensure_web_dependencies(letsencrypt=True)
        self.assertEqual([call.args[0] for call in commands.call_args_list], [
            ['apt-get', 'update'], ['apt-get', 'install', '-y', 'nginx', 'certbot'],
        ])

    def test_available_web_dependencies_do_not_run_package_manager(self):
        with patch.object(manage, 'system_command', return_value='/usr/bin/tool'), \
                patch.object(manage, 'run') as execute:
            manage.ensure_web_dependencies(letsencrypt=True)
        execute.assert_not_called()

    def test_web_dependency_install_must_make_commands_available(self):
        with patch.object(manage, 'system_command', side_effect=lambda command:
                '/usr/bin/apt-get' if command == 'apt-get' else None), \
                patch.object(manage, 'run'):
            with self.assertRaisesRegex(RuntimeError, 'nginx'):
                manage.ensure_web_dependencies(letsencrypt=True)

    def test_missing_web_dependencies_do_not_stop_bot_or_change_configuration(self):
        instance = 'vpn-en'
        folder = manage.instance_path(instance)
        folder.mkdir()
        manage.save_metadata(instance, {'name': instance, 'port': 19000, 'language': 'en'})
        nginx = self.folder / 'nginx'
        nginx.mkdir()
        configuration = nginx / 'yadrenovpn-vpn-en.conf'
        previous = '# Managed by YadrenoVPN local manager: vpn-en\nold config'
        configuration.write_text(previous)
        with patch.object(manage, 'NGINX', nginx), \
                patch.object(manage, 'system_command', return_value=None), \
                patch.object(manage, 'settings') as settings, \
                patch.object(manage, 'stop') as stop, patch.object(manage, 'start') as start, \
                patch.object(manage, 'run') as execute:
            with self.assertRaisesRegex(ValueError, 'nginx'):
                manage.web_setup(instance, 'vpn.example', email='support@example.com')
        self.assertEqual(configuration.read_text(), previous)
        stop.assert_not_called()
        start.assert_not_called()
        settings.assert_not_called()
        execute.assert_not_called()

    def test_resume_refuses_to_change_an_existing_database(self):
        folder = manage.instance_path('vpn-en')
        (folder/'data').mkdir(parents=True)
        manage.save_metadata('vpn-en',{'name':'vpn-en','port':19000,'language':'en','bot_id':'12345'})
        database = folder/'data/vpn_bot.db'
        database.write_bytes(b'data must remain unchanged')
        with self.assertRaises(ValueError):
            manage.resume_install('vpn-en')
        self.assertEqual(database.read_bytes(),b'data must remain unchanged')

    def test_resume_preserves_saved_config_and_incomplete_environment(self):
        instance = 'vpn-en'
        folder = manage.instance_path(instance)
        for item in ('app','data','venv'):
            (folder/item).mkdir(parents=True,exist_ok=True)
        saved = manage.config_text(ROOT,'en',[55],'12345:TEST_TOKEN_IS_NOT_REAL_123456789')
        (folder/'app/config.py').write_text(saved,encoding='utf-8')
        (folder/'venv/partial').write_text('kept')
        manage.save_metadata(instance,{'name':instance,'port':19000,'language':'en','bot_id':'12345'})
        units = self.folder/'units'
        units.mkdir()
        def execute(arguments, **kwargs):
            return subprocess.CompletedProcess(arguments,3 if arguments[1]=='is-active' else 0)
        def prepare(_instance,path,_app,**kwargs):
            self.assertFalse(path.exists())
            path.mkdir()
        with patch.object(manage,'UNITS',units), patch.object(manage,'run',side_effect=execute), \
             patch.object(manage,'set_instance_access'), \
             patch.object(manage,'ensure_venv_support',return_value='/usr/bin/python3'), \
             patch.object(manage,'source_path',return_value=folder/'app'), \
             patch.object(manage,'prepare_venv',side_effect=prepare), patch.object(manage,'migrate'), patch.object(manage,'start'):
            manage.resume_install(instance)
        self.assertEqual((folder/'app/config.py').read_text(encoding='utf-8'),saved)
        self.assertEqual(len(list(folder.glob('venv-incomplete-*/partial'))),1)
        self.assertEqual(manage.metadata(instance)['install_status'],'ready')

    def test_installed_config_retains_required_runtime_defaults(self):
        values = {}
        exec(manage.config_text(ROOT,'fa',[55],'12345:TEST_TOKEN_IS_NOT_REAL_123456789'), values)
        self.assertEqual(values['INSTALLATION_LANGUAGE'], 'fa')
        self.assertEqual(values['ADMIN_IDS'], [55])
        self.assertIn('max_attempts', values['RETRY_CONFIG'])
        self.assertIn('timeout_seconds', values['RETRY_CONFIG'])
        self.assertIn('TELEGRAM_API_URL', values)

    def test_precreated_empty_web_folder_gets_seeded(self):
        from web_tools.source_tree import ensure
        root = self.folder / 'web-instance'
        (root / 'custom_web').mkdir(parents=True)
        with patch('web_tools.source_tree.template', return_value={'src/main.ts':b'local template'}):
            ensure(root)
        self.assertEqual((root / 'custom_web/src/main.ts').read_bytes(), b'local template')

    def test_ui_source_scan_accepts_an_ordinary_file(self):
        from web_tools.editor_files import scan_sources
        root = self.folder / 'source-scan'
        root.mkdir()
        (root / 'main.ts').write_bytes(b'export const ready = true;')
        self.assertEqual(scan_sources(root), {'main.ts':b'export const ready = true;'})

    def test_units_are_isolated_and_unprivileged(self):
        one, two = manage.unit_text('vpn-en'), manage.unit_text('vpn-ru')
        self.assertIn('User=yadreno-vpn-en', one)
        self.assertIn('ProtectSystem=strict', one)
        self.assertIn('NoNewPrivileges=true', one)
        self.assertNotEqual(one, two)
        self.assertNotIn('User=root', one)

    def test_refuse_foreign_config(self):
        existing = self.folder / 'foreign.conf'
        existing.write_text('server { listen 80; }')
        with self.assertRaises(ValueError):
            manage.owned_file(existing, 'vpn-en')
        self.assertEqual(existing.read_text(), 'server { listen 80; }')

    def test_local_copy_excludes_instance_data(self):
        source = self.folder / 'source'
        source.mkdir()
        for filename in ('main.py', 'config.py', 'vpn_bot.db', '.env'):
            (source / filename).write_text('private' if filename != 'main.py' else 'source')
        manage.copy_tree(source, self.folder / 'copy', exclude=manage.EXCLUDE)
        self.assertEqual([p.name for p in (self.folder / 'copy').iterdir()], ['main.py'])

    def test_sqlite_backup_includes_wal(self):
        original, backup = self.folder / 'db.sqlite', self.folder / 'backup.sqlite'
        with closing(sqlite3.connect(original)) as conn, conn:
            conn.execute('PRAGMA journal_mode=WAL')
            conn.execute('CREATE TABLE data(value TEXT)')
            conn.execute("INSERT INTO data VALUES('retained')")
            conn.commit()
            manage.database_copy(original, backup)
        with closing(sqlite3.connect(backup)) as conn:
            self.assertEqual(conn.execute('SELECT value FROM data').fetchone()[0], 'retained')

    def test_failed_web_setup_restores_domain_certificate_and_settings(self):
        instance = 'vpn-en'
        folder = manage.instance_path(instance)
        (folder / 'data').mkdir(parents=True)
        manage.save_metadata(instance, {'name':instance,'port':19000,'language':'en','web':{'domain':'old.example','tls':'custom'}})
        with closing(sqlite3.connect(folder / 'data/vpn_bot.db')) as conn, conn:
            conn.execute('CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT)')
        old = {'web_enabled':'1','web_public_origin':'https://old.example','web_listen_port':'19000',
               'web_listen_host':'127.0.0.1','web_trusted_proxies':'["127.0.0.1/32"]'}
        manage.settings(instance, old)
        nginx, certs = self.folder/'nginx', self.folder/'certs'
        nginx.mkdir()
        (certs/instance).mkdir(parents=True)
        configuration = nginx/'yadrenovpn-vpn-en.conf'
        configuration.write_text('# Managed by YadrenoVPN local manager: vpn-en\nold config')
        (certs/instance/'fullchain.pem').write_text('old certificate')
        (certs/instance/'privkey.pem').write_text('old private key')
        new_cert, new_key = self.folder/'new.pem', self.folder/'new.key'
        new_cert.write_text('new certificate')
        new_key.write_text('new key')
        with patch.object(manage,'NGINX',nginx), patch.object(manage,'CERTS',certs), patch.object(manage,'stop'), \
             patch.object(manage,'start'), patch.object(manage,'run'), \
             patch.object(manage,'ensure_web_dependencies'), \
             patch.object(manage,'validate_certificate',return_value=(new_cert,new_key)), \
             patch.object(manage,'as_user',side_effect=RuntimeError('expected failed web bootstrap')):
            with self.assertRaises(RuntimeError):
                manage.web_setup(instance,'new.example',certificate=new_cert,key=new_key)
        self.assertEqual(manage.settings(instance), old)
        self.assertTrue(configuration.read_text().endswith('old config'))
        self.assertEqual((certs/instance/'privkey.pem').read_text(),'old private key')
        self.assertEqual(manage.metadata(instance)['web']['domain'],'old.example')

    def test_web_rollback_starts_bot_even_when_nginx_is_missing(self):
        instance = 'vpn-en'
        folder = manage.instance_path(instance)
        (folder / 'data').mkdir(parents=True)
        manage.save_metadata(instance, {'name': instance, 'port': 19000, 'language': 'en'})
        with closing(sqlite3.connect(folder / 'data/vpn_bot.db')) as conn, conn:
            conn.execute('CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT)')
        previous_settings = manage.settings(instance)
        nginx = self.folder / 'nginx'
        nginx.mkdir()
        configuration = nginx / 'yadrenovpn-vpn-en.conf'
        previous = '# Managed by YadrenoVPN local manager: vpn-en\nold config'
        configuration.write_text(previous)

        def execute(arguments, **kwargs):
            if arguments[0] == 'nginx' and kwargs.get('check') is False:
                raise FileNotFoundError('nginx')
            return subprocess.CompletedProcess(arguments, 0)

        with patch.object(manage, 'NGINX', nginx), patch.object(manage, 'stop'), \
                patch.object(manage, 'start') as start, patch.object(manage, 'run', side_effect=execute), \
                patch.object(manage, 'ensure_web_dependencies') as dependencies, \
                patch.object(manage, 'as_user', side_effect=RuntimeError('web bootstrap failed')):
            with self.assertRaisesRegex(RuntimeError, 'web bootstrap failed'):
                manage.web_setup(instance, 'vpn.example', external=True)
        start.assert_called_once_with(instance)
        dependencies.assert_not_called()
        self.assertEqual(configuration.read_text(), previous)
        self.assertEqual(manage.settings(instance), previous_settings)

    def test_rollback_restores_code_dependencies_and_database(self):
        folder = manage.instance_path('vpn-en')
        for relative in ('app', 'venv', 'data', 'snapshots/20261204-120000-abcdef12/app', 'snapshots/20261204-120000-abcdef12/venv'):
            (folder / relative).mkdir(parents=True, exist_ok=True)
        (folder / 'app/marker').write_text('new')
        snapshot = folder / 'snapshots/20261204-120000-abcdef12'
        (snapshot / 'app/marker').write_text('old')
        with closing(sqlite3.connect(snapshot / 'database.sqlite')) as conn, conn:
            conn.execute('CREATE TABLE retained(value TEXT)')
            conn.execute("INSERT INTO retained VALUES('user data')")
        with patch.object(manage,'start'), patch.object(manage,'stop'), patch.object(manage,'own'):
            manage.recover('vpn-en', snapshot.name)
            self.assertEqual((folder / 'app/marker').read_text(), 'old')
            with closing(sqlite3.connect(folder / 'data/vpn_bot.db')) as conn:
                self.assertEqual(conn.execute('SELECT value FROM retained').fetchone()[0], 'user data')
            with self.assertRaises(ValueError):
                manage.recover('vpn-en', snapshot.name)


class UrlTests(unittest.TestCase):
    def test_subscription_url_validation(self):
        from bot.utils.subscription_links import safe_subscription_url
        for value in ('javascript:alert(1)', 'https://user:password@host/x', 'https://host/x\n', 'file:///etc/passwd', 'https://host:bad/x'):
            self.assertIsNone(safe_subscription_url(value))
        self.assertEqual(safe_subscription_url('https://sub.example/a?token=x'), 'https://sub.example/a?token=x')


if __name__ == '__main__':
    unittest.main()
