"""Regression coverage for accounts, immutable timed purchases and retention."""
from contextlib import closing
import hashlib
import hmac
import json
import logging
from pathlib import Path
import sqlite3
import sys
import tempfile
import time
import types
import unittest
from unittest.mock import AsyncMock, patch
from urllib.parse import parse_qs, urlencode, urlsplit

if 'config' not in sys.modules:
    config = types.ModuleType('config')
    exec((Path(__file__).resolve().parents[1] / 'config.py.example').read_text(encoding='utf-8'), config.__dict__)
    config.BOT_TOKEN = '123456789:LOCAL_WTPN_TEST_TOKEN_00000'
    config.ADMIN_IDS = [1]
    sys.modules['config'] = config
else:
    config = sys.modules['config']
logging.disable(logging.CRITICAL)

from core import auth, email_recovery
from core.results import CoreError
from core.tariff_terms import first_use_ms, panel_state
from database import connection, migrations, requests as db
from database import db_account_retention as retention


class Fixture(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        patcher = patch.object(connection, 'DB_PATH', Path(directory.name) / 'test.sqlite')
        patcher.start()
        self.addCleanup(patcher.stop)

    async def asyncTearDown(self):
        from core.passwords import close_password_workers
        await close_password_workers()

    async def registered(self, name='test_user', ip='register-fixture'):
        return await auth.register(login=name, password='Test password 123', confirm_password='Test password 123',
                                   accept_terms=True, ip=ip)

    @staticmethod
    def init_data(user_id):
        values = {'user': json.dumps({'id': user_id, 'first_name': 'Test'}), 'auth_date': str(int(time.time()))}
        secret = hmac.new(b'WebAppData', config.BOT_TOKEN.encode(), hashlib.sha256).digest()
        values['hash'] = hmac.new(secret, '\n'.join(f'{key}={value}' for key, value in sorted(values.items())).encode(),
                                  hashlib.sha256).hexdigest()
        return urlencode(values)


class CredentialsTests(Fixture):
    async def test_telegram_link_uses_different_browser_proof_and_telegram_reference(self):
        from core import account_links

        migrations.run_migrations()
        bot_id = account_links.installation_bot_id()
        db.set_setting('web_bot_id', str(bot_id))
        db.set_setting('web_bot_username', 'WTLanguageTestBot')
        account = await self.registered('link_test')
        session = auth.authenticate_session(account['token'])
        link = account_links.start_link(session)
        reference = parse_qs(urlsplit(link['telegram_url']).query)['start'][0].removeprefix('link_')
        self.assertNotEqual(reference, link['token'])
        self.assertNotIn(link['token'], link['telegram_url'])
        with self.assertRaisesRegex(CoreError, 'link_invalid'):
            account_links.link_status(session, reference)
        actor = {'id': 917, 'first_name': 'Fixture'}
        with self.assertRaisesRegex(CoreError, 'link_invalid'):
            account_links.telegram_action(link['token'], actor, bot_id=bot_id, action='confirm')
        account_links.telegram_action(reference, actor, bot_id=bot_id, action='confirm')
        result = await account_links.finish_link(session, link['token'], actor['id'])
        self.assertEqual(result['account_id'], account['account_id'])
        self.assertEqual(result['telegram_id'], actor['id'])
        self.assertEqual(db.get_account_credentials(account['account_id'])['login'], 'link_test')

    async def test_case_insensitive_registration_and_recovery_revokes_all_sessions(self):
        migrations.run_migrations()
        first = await self.registered('Name_Case')
        second = await auth.login(login='NAME_case', password='Test password 123', ip='login')
        self.assertEqual(second['account_id'], first['account_id'])
        row = db.get_account_credentials(first['account_id'])
        self.assertTrue(row['password_hash'].startswith('$argon2id$'))
        self.assertIsNone(row['phone'])
        self.assertEqual(row['recovery_hash'], auth.secret_hash(first['recovery_code']))
        with self.assertRaisesRegex(CoreError, 'registration_failed'):
            await self.registered('name_CASE')
        for login in ('missing', 'name_case'):
            with self.assertRaisesRegex(CoreError, 'authentication_failed'):
                await auth.login(login=login, password='wrong password', ip='login')
        restored = await auth.reset_password(login='name_case', code=first['recovery_code'],
                                             password='Changed password 25', ip='reset')
        self.assertNotEqual(restored, first['recovery_code'])
        for session in (first, second):
            with self.assertRaisesRegex(CoreError, 'authentication_required'):
                auth.authenticate_session(session['token'])
        with self.assertRaisesRegex(CoreError, 'authentication_failed'):
            await auth.reset_password(login='name_case', code=first['recovery_code'],
                                      password='Another password 25', ip='reset')
        self.assertEqual((await auth.login(login='name_case', password='Changed password 25', ip='login'))['account_id'],
                         first['account_id'])

    async def test_one_time_legacy_claim_preserves_owner_and_creates_backup(self):
        with patch.object(migrations, 'LATEST_VERSION', 138):
            migrations.run_migrations()
        from core.passwords import hash_password
        password_hash = await hash_password('Previous password 1')
        with connection.get_db() as conn:
            owner = conn.execute('INSERT INTO users(personal_balance) VALUES (4500)').lastrowid
            conn.execute('INSERT INTO account_credentials(user_id,phone,password_hash,updated_at) VALUES (?,?,?,?)',
                         (owner, '+12025550129', password_hash, int(time.time())))
        migrations.run_migrations()
        copies = list(connection.DB_PATH.parent.glob('migration-backups/v138-*.sqlite'))
        self.assertEqual(len(copies), 1)
        with closing(sqlite3.connect(copies[0])) as backup:
            self.assertEqual(backup.execute('SELECT version FROM schema_version').fetchone()[0], 138)
        claimed = await auth.claim_legacy(phone='+12025550129', current_password='Previous password 1',
            login='returning-user', password='Changed password 2', accept_terms=True, ip='claim')
        self.assertEqual(claimed['account_id'], owner)
        self.assertEqual(db.get_user_balance(owner), 4500)
        self.assertIsNone(db.get_account_credentials(owner)['phone'])
        with self.assertRaisesRegex(CoreError, 'authentication_failed'):
            await auth.claim_legacy(phone='+12025550129', current_password='Previous password 1',
                login='other', password='Changed password 2', accept_terms=True, ip='claim')

    async def test_email_proofs_confirm_address_expire_and_reset_once(self):
        migrations.run_migrations()
        first = await self.registered()
        session = auth.authenticate_session(first['token'])
        db.set_setting('web_recovery_email_enabled', '1')
        smtp = email_recovery.SMTP('relay.test', 587, 'sender@example.test', 'starttls', '', '')
        with patch.object(email_recovery, 'configuration', return_value=smtp), patch.object(email_recovery, '_queue') as queue:
            await email_recovery.start_binding(session=session, password='Test password 123',
                email='owner@example.test', ip='mail', origin='https://vpn.test')
            message = queue.call_args.kwargs
            self.assertNotIn(message['code'], message['public_link'])
            token_id = message['public_link'].rsplit('/', 1)[1]
            self.assertIsNone(db.get_account_credentials(first['account_id'])['recovery_email'])
            email_recovery.verify(token_id=token_id, code=message['code'], ip='verify')
            self.assertEqual(db.get_account_credentials(first['account_id'])['recovery_email'], 'owner@example.test')
            email_recovery.start_reset(login='unknown_account', ip='mail', origin='https://vpn.test')
            self.assertEqual(queue.call_count, 1)
            email_recovery.start_reset(login='test_user', ip='mail', origin='https://vpn.test')
            expired = queue.call_args.kwargs
            with connection.get_db() as conn:
                conn.execute("UPDATE account_email_tokens SET expires_at=1 WHERE purpose='reset'")
            with self.assertRaisesRegex(CoreError, 'authentication_failed'):
                await auth.reset_password(email_id=expired['public_link'].rsplit('/', 1)[1], code=expired['code'],
                                          password='New password 123', ip='reset')
            email_recovery.start_reset(login='test_user', ip='mail', origin='https://vpn.test')
            reset = queue.call_args.kwargs
            args = dict(email_id=reset['public_link'].rsplit('/', 1)[1], code=reset['code'],
                        password='New password 123', ip='reset')
            db.set_setting('web_recovery_email_enabled', '0')
            with self.assertRaisesRegex(CoreError, 'recovery_unavailable'):
                await auth.reset_password(**args)
            db.set_setting('web_recovery_email_enabled', '1')
            await auth.reset_password(**args)
            with self.assertRaisesRegex(CoreError, 'authentication_failed'):
                await auth.reset_password(**args)

    async def test_telegram_recovery_requires_fresh_signed_identity(self):
        migrations.run_migrations()
        telegram = auth.telegram_login(init_data=self.init_data(842), bot_token=config.BOT_TOKEN, ip='telegram')
        session = auth.authenticate_session(telegram['token'])
        credentials = await auth.set_credentials(session=session, login='tele_user', password='Test password 123',
                                                 accept_terms=True, ip='set')
        changed = auth.authenticate_session(credentials['token'])
        with self.assertRaisesRegex(CoreError, 'reauthentication_required'):
            await auth.reset_password(session=changed, password='New password 123', ip='reset')
        fresh = auth.telegram_login(init_data=self.init_data(842), bot_token=config.BOT_TOKEN, ip='telegram')
        code = await auth.reset_password(session=auth.authenticate_session(fresh['token']),
                                         password='New password 123', ip='reset')
        self.assertEqual(len(code), 32)
        for saved in (credentials, fresh, telegram):
            with self.assertRaisesRegex(CoreError, 'authentication_required'):
                auth.authenticate_session(saved['token'])


class RetentionAndTermsTests(Fixture):
    def user(self, telegram_id, balance=0):
        with connection.get_db() as conn:
            return conn.execute('INSERT INTO users(telegram_id,last_activity_at,personal_balance) VALUES (?,?,?)',
                                (telegram_id, int(time.time()) - 31 * 86400, balance)).lastrowid

    def payment(self, user_id, order_id, status='paid'):
        with connection.get_db() as conn:
            conn.execute("""INSERT INTO payments
                (user_id,order_id,purpose,status,paid_at,fulfillment_status,nominal_amount_minor)
                VALUES (?,?,'key_purchase',?,datetime('now','-31 days'),'completed',1500)""",
                (user_id, order_id, status))

    async def test_durable_cleanup_archives_financial_rows_and_skips_protected_owners(self):
        migrations.run_migrations()
        from bot.services.account_retention import run_due
        idle = self.user(513)
        self.payment(idle, 'archived-order')
        admin = self.user(config.ADMIN_IDS[0])
        balance = self.user(515, 1)
        pending = self.user(516)
        paid_draft = self.user(517)
        self.payment(pending, 'pending-order', 'pending')
        self.payment(paid_draft, 'unactivated-order')
        with connection.get_db() as conn:
            tariff = conn.execute('SELECT id FROM tariffs LIMIT 1').fetchone()[0]
            key = conn.execute('INSERT INTO vpn_keys(user_id,tariff_id,first_use_duration_ms) VALUES(?,?,3600000)',
                               (paid_draft, tariff)).lastrowid
            conn.execute("UPDATE payments SET vpn_key_id=? WHERE order_id='unactivated-order'", (key,))
        db.set_setting('account_cleanup_enabled', '1')
        await run_due()
        await run_due()
        with connection.get_db() as conn:
            self.assertIsNone(conn.execute('SELECT 1 FROM users WHERE id=?', (idle,)).fetchone())
            self.assertEqual(conn.execute("SELECT user_id, nominal_amount_minor FROM payments WHERE order_id='archived-order'").fetchone()[:], (0, 1500))
            for user in (admin, balance, pending, paid_draft):
                self.assertIsNotNone(conn.execute('SELECT 1 FROM users WHERE id=?', (user,)).fetchone())
            self.assertEqual(conn.execute('PRAGMA foreign_key_check').fetchall(), [])
        self.assertEqual(retention.journal()[0], 1)
        self.assertEqual(len(retention.journal()[1]), 1)

    async def test_panel_outage_and_parallel_activity_prevent_account_deletion(self):
        migrations.run_migrations()
        from bot.services.account_retention import _remove
        from database.db_user_administration import _binding, begin_user_deletion, get_user_deletion_snapshot
        owner = self.user(901)
        with connection.get_db() as conn:
            panel = conn.execute("""INSERT INTO servers(name,host,port,web_base_path,login,password)
                VALUES('local','panel.test',443,'/','qa','qa')""").lastrowid
            tariff = conn.execute('SELECT id FROM tariffs LIMIT 1').fetchone()[0]
            conn.execute("""INSERT INTO vpn_keys(user_id,tariff_id,server_id,panel_email,sub_id,expires_at)
                VALUES(?,?,?,'user_901_test','test-sub',datetime('now','-31 days'))""", (owner, tariff, panel))
        now = int(time.time())
        policy = dict(now=now, cutoff=now - 30 * 86400, admin_ids=frozenset())
        with patch('bot.services.account_retention.get_client', new=AsyncMock(side_effect=OSError)):
            with self.assertRaises(OSError):
                await _remove(owner, policy, 1)
        snapshot = get_user_deletion_snapshot(owner)
        retention.touch_activity(owner)
        self.assertIsNone(begin_user_deletion(owner, retention=policy,
            verified={_binding(key) for key in snapshot['keys']}))
        self.assertFalse(db.get_user_by_id(owner)['deletion_pending'])

    async def test_paid_hourly_terms_are_immutable_and_purchase_replays_one_key(self):
        migrations.run_migrations()
        owner = self.user(601)
        tariff = db.add_tariff('Two hours', 0, price_minor=500, duration_spec=(2, 'hour', 'first_use'))
        self.payment(owner, 'hour-order')
        with connection.get_db() as conn:
            conn.execute('UPDATE payments SET tariff_id=? WHERE order_id=?', (tariff, 'hour-order'))
            from database.db_order_terms import _save_order_terms_with_conn
            _save_order_terms_with_conn(conn, 'hour-order', tariff, 'RUB')
        db.save_tariff_terms(tariff, 12, 'hour', 'first_use')
        args = dict(user_id=owner, tariff_id=tariff, days=0, traffic_limit_bytes=1024)
        created = db.fulfill_key_purchase_once('hour-order', **args)
        replay = db.fulfill_key_purchase_once('hour-order', **args)
        self.assertTrue(replay['already_applied'])
        self.assertEqual(replay['key_id'], created['key_id'])
        key = db.get_vpn_key_by_id(created['key_id'])
        from bot.services.vpn_api import get_key_expiry_time_ms
        self.assertEqual(get_key_expiry_time_ms(key), -7_200_000)
        self.assertEqual(panel_state(key), 'awaiting_first_use')
        self.assertEqual(first_use_ms(db.get_tariff_by_id(tariff)), 43_200_000)
        now = int(time.time())
        observed = {**key, 'server_id': 1, 'panel_term_checked_at': now, 'panel_term_enabled': 1}
        for expiry, enable, offset, expected in (
            (-7_200_000, 1, 0, 'awaiting_first_use'), ((now + 5) * 1000, 1, 0, 'active'),
            ((now - 5) * 1000, 0, 0, 'expired'), ((now + 5) * 1000, 0, 0, 'disabled'),
            ((now + 5) * 1000, 1, 400, 'state_unavailable'),
        ):
            self.assertEqual(panel_state({**observed, 'panel_term_expiry_ms': expiry, 'panel_term_enabled': enable},
                                         now=now + offset), expected)


class LocalizationTests(Fixture):
    def test_administration_is_russian_in_each_installation_and_user_pages_keep_their_language(self):
        from bot.keyboards import admin_misc, admin_payments, admin_servers, admin_settings, admin_tariffs
        from bot.services.notifications import _get_action_text
        from database.db_language import refresh_installation_language
        from localization import LANGUAGES, catalog, language, text

        folder = connection.DB_PATH.parent
        expected = None
        for locale in LANGUAGES:
            with self.subTest(locale=locale), patch.object(config, 'INSTALLATION_LANGUAGE', locale), \
                    patch.object(connection, 'DB_PATH', folder / (locale + '.sqlite')):
                migrations.run_migrations()
                self.assertEqual(refresh_installation_language(), locale)
                with patch.object(admin_payments, 'is_payment_admin_visible', return_value=True):
                    payments = admin_payments.payments_menu_kb(True, True, True)
                keyboards = [admin_misc.admin_main_menu_kb(), admin_misc.marketing_menu_kb(), payments,
                             admin_settings.bot_settings_kb(), admin_servers.server_view_kb(1, True, True),
                             admin_tariffs.tariff_view_kb(1, True, True)]
                labels = [button.text for markup in keyboards for row in markup.inline_keyboard for button in row]
                self.assertEqual(text('admin_misc.admin_main_menu_kb.1'),
                                 catalog('admin', 'ru')['admin_misc.admin_main_menu_kb.1'])
                self.assertRegex(_get_action_text({'purpose': 'key_purchase'}), '[А-Яа-я]')
                if expected is None:
                    expected = labels
                self.assertEqual(labels, expected)
                self.assertTrue(any('Очистка' in label for label in labels))
                with connection.get_db() as conn:
                    page = conn.execute("SELECT text_default FROM pages WHERE page_key='main'").fetchone()[0]
                self.assertEqual(page, catalog('seed', locale)['page.main.text'])
                self.assertEqual(language(), locale)


if __name__ == '__main__':
    unittest.main()
