CREATE TABLE account_credentials (
            user_id INTEGER PRIMARY KEY REFERENCES users(id),
            phone TEXT NOT NULL UNIQUE, password_hash TEXT NOT NULL,
            phone_verified INTEGER NOT NULL DEFAULT 0 CHECK(phone_verified IN (0, 1)),
            version INTEGER NOT NULL DEFAULT 1,
            updated_at INTEGER NOT NULL
        );
CREATE TABLE account_link_requests (
            token_hash TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id),
            session_hash TEXT NOT NULL REFERENCES account_sessions(token_hash),
            telegram_id INTEGER, telegram_username TEXT, telegram_first_name TEXT, telegram_last_name TEXT,
            created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
            telegram_confirmed_at INTEGER, completed_at INTEGER,
            state TEXT NOT NULL DEFAULT 'pending'
                CHECK(state IN ('pending', 'confirmed', 'completed', 'conflict'))
        , bot_id INTEGER, target_user_id INTEGER REFERENCES users(id), target_credential_version INTEGER);
CREATE TABLE account_operations (
            id TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id),
            kind TEXT NOT NULL, idempotency_key TEXT NOT NULL, fingerprint TEXT NOT NULL,
            request_json TEXT NOT NULL, result_json TEXT,
            order_id TEXT REFERENCES payments(order_id),
            created_at INTEGER NOT NULL, completed_at INTEGER, purged_at INTEGER, last_error_code TEXT,
            UNIQUE(user_id, kind, idempotency_key)
        );
CREATE TABLE account_sessions (
            token_hash TEXT PRIMARY KEY, csrf_hash TEXT NOT NULL,
            user_id INTEGER NOT NULL REFERENCES users(id),
            source TEXT NOT NULL CHECK(source IN ('site', 'mini_app')),
            credential_version INTEGER NOT NULL,
            created_at INTEGER NOT NULL, authenticated_at INTEGER NOT NULL,
            expires_at INTEGER NOT NULL, revoked_at INTEGER
        , authentication_method TEXT NOT NULL DEFAULT 'password');
CREATE TABLE auth_challenges (
        id TEXT PRIMARY KEY, phone TEXT NOT NULL, purpose TEXT NOT NULL
            CHECK(purpose IN ('register', 'reset', 'credentials')),
        session_hash TEXT, user_id INTEGER REFERENCES users(id),
        method TEXT NOT NULL CHECK(method IN ('ucaller', 'smsaero_mobile', 'smsaero_sms')),
        code_hash TEXT, proof_hash TEXT, provider_request_id TEXT,
        provider_config_hash TEXT NOT NULL,
        provider_state TEXT NOT NULL DEFAULT 'waiting'
            CHECK(provider_state IN ('waiting', 'code_required', 'confirmed', 'failed')),
        next_provider_check_at INTEGER NOT NULL DEFAULT 0,
        state TEXT NOT NULL CHECK(state IN ('sending', 'sent', 'failed', 'unknown', 'verified', 'used')),
        attempts INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL, verified_at INTEGER, used_at INTEGER,
        CHECK((method = 'smsaero_mobile' AND code_hash IS NULL)
            OR (method != 'smsaero_mobile' AND code_hash IS NOT NULL))
    );
CREATE TABLE auth_rate_limits (
            bucket TEXT PRIMARY KEY, window_start INTEGER NOT NULL, count INTEGER NOT NULL
        );
CREATE TABLE balance_operations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            operation_type TEXT NOT NULL,
            delta_cents INTEGER NOT NULL,
            balance_before INTEGER NOT NULL,
            balance_after INTEGER NOT NULL,
            source TEXT NOT NULL,
            reason TEXT,
            reference_type TEXT,
            reference_id TEXT,
            performed_by INTEGER,
            metadata TEXT,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
        , currency TEXT NOT NULL DEFAULT 'RUB', delta_minor INTEGER NOT NULL DEFAULT 0);
CREATE TABLE base_currency_switches (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            from_currency TEXT NOT NULL,
            to_currency TEXT NOT NULL,
            to_units_per_from TEXT NOT NULL,
            admin_telegram_id INTEGER NOT NULL,
            backup_path TEXT NOT NULL,
            converted_tariffs INTEGER NOT NULL DEFAULT 0,
            converted_balances INTEGER NOT NULL DEFAULT 0,
            converted_referral_rows INTEGER NOT NULL DEFAULT 0,
            canceled_intents INTEGER NOT NULL DEFAULT 0,
            created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
CREATE TABLE core_events (
        event_id TEXT PRIMARY KEY,
        event_name TEXT NOT NULL,
        source_id TEXT NOT NULL,
        occurred_at TEXT NOT NULL,
        payload TEXT NOT NULL,
        UNIQUE(event_name, source_id)
    );
CREATE TABLE currency_rates (
            base_currency TEXT NOT NULL,
            target_currency TEXT NOT NULL,
            units_per_base TEXT NOT NULL,
            updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY (base_currency, target_currency)
        );
INSERT INTO "currency_rates" VALUES('RUB','USDT','0.01052631578947368421052631579',CURRENT_TIMESTAMP);
INSERT INTO "currency_rates" VALUES('RUB','XTR','0.8097165991902834008097165992',CURRENT_TIMESTAMP);
CREATE TABLE extension_completion_jobs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            extension_id TEXT NOT NULL,
            handler_name TEXT NOT NULL,
            workflow_id TEXT NOT NULL,
            order_id TEXT NOT NULL REFERENCES payments(order_id) ON DELETE CASCADE,
            key_id INTEGER REFERENCES vpn_keys(id) ON DELETE SET NULL,
            stage TEXT NOT NULL DEFAULT 'key_configured',
            state TEXT NOT NULL DEFAULT 'waiting'
                CHECK(state IN (
                    'waiting', 'ready', 'processing', 'retry',
                    'completed', 'degraded'
                )),
            attempts INTEGER NOT NULL DEFAULT 0,
            next_retry_at TIMESTAMP,
            lease_until TIMESTAMP,
            last_error_code TEXT,
            created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            completed_at TIMESTAMP,
            UNIQUE(extension_id, handler_name, workflow_id),
            CHECK(LENGTH(TRIM(extension_id)) > 0),
            CHECK(LENGTH(TRIM(handler_name)) > 0),
            CHECK(LENGTH(TRIM(workflow_id)) > 0),
            CHECK(attempts >= 0)
        );
CREATE TABLE extension_core_operations (
            extension_id TEXT NOT NULL,
            idempotency_key TEXT NOT NULL,
            operation TEXT NOT NULL,
            target_user_id INTEGER,
            amount INTEGER,
            reason TEXT,
            status TEXT NOT NULL,
            metadata TEXT,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, request_fingerprint TEXT,
            PRIMARY KEY (extension_id, idempotency_key)
        );
CREATE TABLE extension_event_deliveries (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        event_id TEXT NOT NULL REFERENCES core_events(event_id),
        extension_id TEXT NOT NULL,
        handler_name TEXT NOT NULL,
        state TEXT NOT NULL DEFAULT 'pending'
            CHECK(state IN ('pending', 'processing', 'completed', 'degraded')),
        attempts INTEGER NOT NULL DEFAULT 0,
        next_attempt_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
        lease_until TEXT,
        claim_token TEXT,
        last_error_code TEXT,
        completed_at TEXT,
        UNIQUE(event_id, extension_id, handler_name)
    );
CREATE TABLE extension_scheduled_tasks (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        task_id TEXT NOT NULL UNIQUE,
        contract_version INTEGER NOT NULL DEFAULT 1 CHECK(contract_version = 1),
        extension_id TEXT NOT NULL,
        handler_name TEXT NOT NULL,
        user_id INTEGER,
        telegram_id INTEGER,
        payload TEXT NOT NULL,
        created_at TEXT NOT NULL,
        run_at TEXT NOT NULL,
        state TEXT NOT NULL DEFAULT 'pending'
            CHECK(state IN ('pending', 'processing', 'completed', 'degraded')),
        attempts INTEGER NOT NULL DEFAULT 0,
        next_attempt_at TEXT NOT NULL,
        lease_until TEXT,
        claim_token TEXT,
        last_error_code TEXT,
        completed_at TEXT
    );
CREATE TABLE extension_schema_versions (
            extension_id TEXT PRIMARY KEY,
            version INTEGER NOT NULL DEFAULT 0,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
        );
CREATE TABLE extension_storage (
            extension_id TEXT NOT NULL,
            key TEXT NOT NULL,
            value TEXT,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            PRIMARY KEY (extension_id, key)
        );
CREATE TABLE key_entitlements (
            key_id INTEGER PRIMARY KEY REFERENCES vpn_keys(id) ON DELETE CASCADE,
            order_id TEXT NOT NULL REFERENCES payments(order_id),
            tariff_json TEXT NOT NULL
        );
CREATE TABLE key_lifecycle_event_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            vpn_key_id INTEGER NOT NULL REFERENCES vpn_keys(id) ON DELETE CASCADE,
            event_name TEXT NOT NULL,
            event_token TEXT NOT NULL,
            metadata_json TEXT,
            emitted_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            UNIQUE (vpn_key_id, event_name, event_token)
        );
CREATE TABLE key_operation_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            vpn_key_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            operation_type TEXT NOT NULL,
            delta_days INTEGER DEFAULT 0,
            source TEXT NOT NULL,
            reason TEXT,
            reference_type TEXT,
            reference_id TEXT,
            expires_before TEXT,
            expires_after TEXT,
            metadata TEXT,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
        );
CREATE TABLE lapsed_coupon_deliveries (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            lapse_token TEXT NOT NULL,
            lapsed_at TIMESTAMP NOT NULL,
            coupon_id INTEGER,
            status TEXT NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'sent', 'failed', 'canceled')),
            attempts INTEGER NOT NULL DEFAULT 0,
            last_error TEXT,
            created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            sent_at TIMESTAMP,
            UNIQUE (user_id, lapse_token),
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE,
            FOREIGN KEY (coupon_id) REFERENCES promo_codes(id) ON DELETE SET NULL
        );
CREATE TABLE module_uploads (
        id TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id), module_id TEXT NOT NULL,
        filename TEXT NOT NULL, content_type TEXT NOT NULL, size INTEGER NOT NULL,
        relative_path TEXT NOT NULL UNIQUE, persistent INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL, telegram_file_id TEXT
    );
CREATE TABLE module_webhook_bindings (
        module_id TEXT NOT NULL, name TEXT NOT NULL, reference TEXT NOT NULL,
        user_id INTEGER NOT NULL REFERENCES users(id), PRIMARY KEY(module_id,name,reference)
    );
CREATE TABLE module_webhooks (
        id TEXT PRIMARY KEY, module_id TEXT NOT NULL, name TEXT NOT NULL, version TEXT NOT NULL, event_id TEXT NOT NULL,
        fingerprint TEXT NOT NULL, payload_json TEXT, task_id TEXT NOT NULL UNIQUE,
        created_at INTEGER NOT NULL,
        UNIQUE(module_id,name,event_id)
    );
CREATE TABLE notification_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            vpn_key_id INTEGER NOT NULL,
            sent_at DATE NOT NULL,
            FOREIGN KEY (vpn_key_id) REFERENCES vpn_keys(id)
        );
CREATE TABLE page_routes (
            route_key TEXT PRIMARY KEY,
            page_key TEXT NOT NULL,
            guard_names TEXT NOT NULL DEFAULT '[]',
            hook_names TEXT NOT NULL DEFAULT '[]',
            is_enabled INTEGER NOT NULL DEFAULT 1,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (page_key) REFERENCES pages(page_key)
        );
INSERT INTO "page_routes" VALUES('balance_topup_result','balance_topup_result','["not_banned"]','[]',1,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP);
INSERT INTO "page_routes" VALUES('profile','custom_profile','["not_banned"]','[]',1,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP);
CREATE TABLE pages (
            page_key         TEXT PRIMARY KEY,
            text_default     TEXT NOT NULL DEFAULT '',
            image_default    TEXT,
            media_type_default TEXT,
            buttons_default  TEXT NOT NULL DEFAULT '[]',
            text_custom      TEXT,
            image_custom     TEXT,
            media_type_custom TEXT,
            updated_at       TIMESTAMP,
            buttons_custom   TEXT,
            guard_names      TEXT NOT NULL DEFAULT '[]',
            hook_names       TEXT NOT NULL DEFAULT '[]'
        , page_kind TEXT NOT NULL DEFAULT 'unknown' CHECK (page_kind IN ('core', 'custom', 'legacy_custom', 'unknown')));
INSERT INTO "pages" VALUES('access_blocked','⛔ <b>Access blocked</b>

Your account is blocked. Contact support.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('action_unavailable','⚠️ <b>Action not available</b>

Open the desired section again and try again.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('balance_insufficient','💎 <b>Insufficient funds</b>

Your balance: <b>%payment_balance%</b>
Payment due: <b>%payment_amount%</b>',NULL,NULL,'[{"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('balance_topup_amount','💰 <b>Balance top-up</b>

Enter the amount in base currency (%payment_base_currency%) that you want to credit to your balance.

For example: <code>500</code>',NULL,NULL,'[{"id": "btn_back_main", "label": "❌ Cancel", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('balance_topup_amount_invalid','⚠️ <b>Invalid amount</b>

Enter a positive number without additional characters.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('balance_topup_result','✅ <b>Balance topped up</b>

Balance credited: <b>%платеж_номинал%</b>
Paid: <b>%платеж_сумма%</b>

%payment_coupon%',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('custom_profile','👤 <b>Personal account</b>

Name: <b>%user_name%</b>
Telegram ID: <code>%telegram_id%</code>
Username: %user_username%
Registration date: %user_registered_at%
Balance: <b>%user_balance%</b>

━━━━━━━━━━━━━━━
🔑 <b>Keys</b>
Total: <b>%keys_total%</b>
Active: <b>%keys_active%</b>
Expired: <b>%keys_expired%</b>',NULL,NULL,'[{"id": "btn_profile_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_profile_buy", "label": "💳 Buy a key", "color": "secondary", "row": 0, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_buy"}, {"id": "btn_profile_referral", "label": "🔗 Referral system", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_referral"}, {"id": "btn_profile_show_id", "label": "🆔 My ID", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_show_id"}, {"id": "btn_profile_help", "label": "❓ Help", "color": "secondary", "row": 2, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_help"}, {"id": "btn_profile_back_main", "label": "🈴 Home", "color": "secondary", "row": 3, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('demo_payment','🏦 <b>Demo payment</b>

This is a demo mode. No real charge is made.

🎫 Tariff: <b>%payment_tariff%</b>
📅 Term: <b>%payment_term%</b>
💰 Amount: <b>%payment_amount%</b>',NULL,NULL,'[{"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('expired_keys_deleted','🗑️ <b>Inactive keys deleted</b>

These VPN keys have been inactive for at least %retention_days% days: they have expired or used up their traffic allowance, so we removed them from the bot:

%deleted_keys%

If you need a VPN again, click “Buy a key” - new access can be obtained at any time.',NULL,NULL,'[{"id": "btn_buy_key", "label": "💳 Buy a key", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_buy"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('expiry_notification_actions','',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('help','🔐 This bot provides access to a VPN service.

<b>How it works:</b>
1. Buy a key through the “Buy a Key” section

2. Install a VPN client for your device:

Hiddify or v2rayNG or V2Box
Detailed instructions for setting up a VPN👇 https://telegra.ph/Kak-nastroit-VPN-Gajd-za-2-minuty-01-23

3. Import the key into the application

4. Connect and enjoy! 🚀

---
Developer @plushkin_blog
---',NULL,NULL,'[{"id": "btn_news", "label": "📢 News", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "url", "action_value": "https://%telegram_link_domain%/plushkin_blog"}, {"id": "btn_support", "label": "💬 Support", "color": "secondary", "row": 0, "col": 1, "is_hidden": false, "action_type": "url", "action_value": "https://%telegram_link_domain%/plushkin_chat"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_delivery','✅ <b>Your VPN key!</b>

%ключ_для_копирования%
☝️ Click to copy.

📱 <b>Instructions:</b>
1. Copy the link or scan the QR code.
2. Import it into your VPN client. Use the instructions button below to find a suitable client.
3. Click connect!',NULL,NULL,'[{"id": "btn_help", "label": "📄 Instructions", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_help"}, {"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_delivery_failed','❌ <b>Error issuing key</b>

Try later or contact support.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_delivery_partial','📋 <b>Your VPN key</b>

%ключ_для_копирования%

⚠️ The full configuration could not be obtained. Please try again later.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_details','🔑 <b>%key(field=name)%</b>

<b>Status:</b> %key(field=status)%
<b>Server:</b> %key(field=server)%
<b>Tariff:</b> %key(field=tariff)%
<b>Devices:</b> %key(field=device_limit)%
<b>Traffic:</b> %key(field=traffic)%
<b>Valid until:</b> %key(field=expires_at)%

📜 <b>Transaction history:</b>
%key_history%',NULL,NULL,'[{"id": "btn_key_show_subscription", "label": "📋 Show subscription", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_key_configure", "label": "⚙️ Configure", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_key_renew", "label": "📈 Extend", "color": "secondary", "row": 0, "col": 1, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_key_replace", "label": "🔄 Replace", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_key_delete", "label": "🗑 Delete", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_key_rename", "label": "✏️ Rename", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 3, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 3, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}, {"id": "btn_key_devices", "label": "📱 My devices", "color": "secondary", "row": 2, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_devices','📱 <b>My devices</b>

%devices_list%',NULL,NULL,'[{"id": "btn_key_device_items", "label": "🗑 %item_name%", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system_collection", "action_value": null}, {"id": "btn_key_devices_back", "label": "⬅️ Back", "color": "secondary", "row": 100, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 100, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_not_found','❌ <b>Key not found</b>

The key has been deleted, is out of date or belongs to another user.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_operation_failed','❌ <b>Operation failed</b>

Try again later or contact support.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_operation_unavailable','⚠️ <b>Key action is not available</b>

Open the key card again and try again.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_progress','⏳ <b>Processing your key</b>

Please wait a moment.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_rename_invalid','⚠️ <b>Invalid name</b>

Enter a non-empty name of no more than 30 characters.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_rename_prompt','✏️ <b>Rename the key</b>

Current name: <b>%key(field=name)%</b>

Enter a new name for the key (max. 30 characters):
<i>(Send any text)</i>',NULL,NULL,'[{"id": "btn_key_flow_back", "label": "❌ Cancel", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_renewed','✅ <b>Key extended</b>

🔑 <b>%key(field=name)%</b>
New term: <b>%payment_term%</b>.

%payment_coupon%',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_replace_confirm','⚠️ <b>Confirmation of replacement</b>

Key: <b>%key(field=name)%</b>
New server: <b>%selected_server%</b>

The old key or link will stop working. Update your settings in the app.

Are you sure?',NULL,NULL,'[{"id": "btn_key_flow_confirm", "label": "✅ Yes, replace", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_key_flow_back", "label": "❌ Cancel", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_replace_server_select','🔄 <b>Replace key</b>

You can recreate the key on another or the same server.
The old key will be deleted, but the validity period will remain the same.

Select server:',NULL,NULL,'[{"id": "btn_server_items", "label": "🌐 %item_name%", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system_collection", "action_value": null}, {"id": "btn_key_flow_back", "label": "❌ Cancel", "color": "secondary", "row": 1000, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_replace_server_unavailable','⚠️ <b>There are no connections available on the server</b>

Return to the key card and choose a different server for the replacement key.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_show_unconfigured','📋 <b>Show key</b>

⚠️ The key has not yet been created on the server.
Contact support.',NULL,NULL,'[{"id": "btn_help", "label": "📄 Instructions", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_help"}, {"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_status','%ключ_статус_заголовок%

%ключ_статус_текст%',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('key_subscription_host_select','🔗 <b>Main subscription</b>

Select the key whose subscription should include this key’s servers.

This key will also remain available separately. If there are more than 50 options, the first 50 are shown in the list.',NULL,NULL,'[{"id": "btn_subscription_host_items", "label": "🔗 %item_name%", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system_collection", "action_value": null}, {"id": "btn_subscription_host_skip", "label": "⏭ Continue separately", "color": "secondary", "row": 1000, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('lapsed_key_coupon','🎁 <b>Coupon for you</b>

We noticed that you did not renew your VPN key and we want to help you get back.

Your discount coupon <b>%promo_discount%%</b>:
<pre>%promo_code%</pre>
The coupon is valid until <b>%promo_expires_at%</b>.

Enter it in the promotional code field for your next purchase or renewal.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('main','🔐 <b>Welcome to the VPN bot!</b>

Fast, secure and anonymous access to the Internet.
No logs, no problems! 🚀

📋 <b>Tariffs:</b>
%tariffs%',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_buy_key", "label": "💳 Buy a key", "color": "secondary", "row": 0, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_buy"}, {"id": "btn_trial", "label": "🎁 Trial subscription", "color": "secondary", "row": 1, "col": 0, "is_hidden": true, "action_type": "internal", "action_value": "cmd_trial"}, {"id": "btn_referral", "label": "🔗 Referral link", "color": "secondary", "row": 2, "col": 0, "is_hidden": true, "action_type": "internal", "action_value": "cmd_referral"}, {"id": "btn_help", "label": "❓ Help", "color": "secondary", "row": 2, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_help"}, {"id": "btn_support", "label": "💬 Write to support", "color": "secondary", "row": 3, "col": 0, "is_hidden": true, "action_type": "internal", "action_value": "cmd_support"}, {"id": "open_web_cabinet", "label": "🌐 Personal account", "color": "secondary", "row": 4, "col": 0, "is_hidden": true, "action_type": "web_app", "action_value": "%web_app_url%"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('my_keys','🔑 <b>My keys</b>

%список_ключей%

Select a key to manage:',NULL,NULL,'[{"id": "btn_key_items", "label": "%item_status_indicator% %item_name%", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system_collection", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1000, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('my_keys_empty','🔑 <b>My keys</b>

You do not have VPN keys yet.

Click “Buy Key” to purchase access! 🚀',NULL,NULL,'[{"id": "btn_buy_key", "label": "💳 Buy a key", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_buy"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('my_keys_key_deleted','✅ <b>Key deleted</b>

Key <b>%key(field=name)%</b> successfully deleted.',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('new_key_no_servers','⚠️ <b>No servers available</b>

Unfortunately, there are no servers available at the moment.
Please contact support.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('new_key_server_select','🌐 <b>Select server</b>

%экран_данные%',NULL,NULL,'[{"id": "btn_server_items", "label": "🌐 %item_name%", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system_collection", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1000, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_auto_completed','✅ <b>Payment confirmed</b>

The operation was completed automatically.

%payment_coupon%',NULL,NULL,'[{"id": "btn_my_keys", "label": "🔑 My keys", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_my_keys"}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_canceled','⚪ <b>Payment canceled</b>

Choose another payment method or come back later.',NULL,NULL,'[{"id": "btn_intent_check", "label": "✅ I paid", "row": 0, "col": 0, "action_type": "system", "action_value": null, "color": "secondary", "is_hidden": false}, {"id": "btn_intent_methods", "label": "🔄 Change method", "row": 1, "col": 0, "action_type": "system", "action_value": null, "color": "secondary", "is_hidden": false}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "row": 2, "col": 0, "action_type": "system", "action_value": null, "color": "secondary", "is_hidden": false}, {"id": "btn_back_main", "label": "🈴 Home", "row": 3, "col": 0, "action_type": "internal", "action_value": "cmd_back_main", "color": "secondary", "is_hidden": false}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_check_wait','⏳ <b>Verification is not yet available</b>

Repeat after %payment_wait_seconds% seconds.',NULL,NULL,'[{"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_completed','✅ <b>Payment was successful!</b>

%payment_coupon%',NULL,NULL,'[]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_coupon_message','',NULL,NULL,'[]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_creating','⏳ <b>Creating payment</b>

Please wait a moment.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_failed','❌ <b>Failed to process payment</b>

Try later or choose another payment method.',NULL,NULL,'[{"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_link_renewal','💳 <b>Payment for renewal</b>

🔑 <b>%key(field=name)%</b>
💰 Amount: <b>%payment_amount%</b>
%payment_discount_line%
Proceed to payment using the button below.

<i>The status will be updated automatically; if manual verification is available, use the button below.</i>',NULL,NULL,'[{"id": "btn_intent_open", "label": "💳 Proceed to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_check", "label": "✅ I paid", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 2, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 3, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 3, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_link_topup','💰 <b>Balance top-up</b>

To be credited: <b>%payment_nominal%</b>
Amount due: <b>%payment_amount%</b>
Proceed to payment using the button below.

<i>The status will be updated automatically; if manual verification is available, use the button below.</i>',NULL,NULL,'[{"id": "btn_intent_open", "label": "💳 Proceed to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_check", "label": "✅ I paid", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 2, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 3, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 3, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_method_select','💳 <b>Select payment method</b>

%payment_tariff%
💰 Amount due: <b>%payment_amount%</b>
%payment_discount_line%
Select payment method:',NULL,NULL,'[{"id":"btn_intent_provider_cryptobot","label":"💎 CryptoBot","color":"secondary","row":0,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_crypto","label":"🪙 Pay USDT","color":"secondary","row":0,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_stars","label":"⭐ Pay with stars","color":"secondary","row":1,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_cards","label":"💳 TG payments","color":"secondary","row":2,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_yookassa_qr","label":"📱 YooKassa","color":"secondary","row":3,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_wata","label":"🌊 WATA","color":"secondary","row":4,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_platega","label":"💸 Platega","color":"secondary","row":5,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_cardlink","label":"🔗 Cardlink","color":"secondary","row":6,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_demo","label":"🏦 Demo payment","color":"secondary","row":7,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_balance","label":"💎 Use balance","color":"secondary","row":11,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_cancel","label":"⬅️ Back","color":"secondary","row":12,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_back_main","label":"🈴 Home","color":"secondary","row":12,"col":1,"is_hidden":false,"action_type":"internal","action_value":"cmd_back_main"},{"id":"btn_intent_provider_nowpayments","label":"🪙 NOWPayments","color":"secondary","row":8,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_stripe","label":"💳 Stripe","color":"secondary","row":8,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_paypal","label":"💳 PayPal","color":"secondary","row":9,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_paytabs","label":"💳 PayTabs","color":"secondary","row":9,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_myfatoorah","label":"💳 MyFatoorah","color":"secondary","row":10,"col":0,"is_hidden":false,"action_type":"system","action_value":null}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_method_select_renewal','💳 <b>Key renewal</b>

🔑 <b>%key(field=name)%</b>
💰 Amount due: <b>%payment_amount%</b>
%payment_discount_line%
Select payment method:',NULL,NULL,'[{"id":"btn_intent_provider_cryptobot","label":"💎 CryptoBot","color":"secondary","row":0,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_crypto","label":"🪙 Pay USDT","color":"secondary","row":0,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_stars","label":"⭐ Pay with stars","color":"secondary","row":1,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_cards","label":"💳 TG payments","color":"secondary","row":2,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_yookassa_qr","label":"📱 YooKassa","color":"secondary","row":3,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_wata","label":"🌊 WATA","color":"secondary","row":4,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_platega","label":"💸 Platega","color":"secondary","row":5,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_cardlink","label":"🔗 Cardlink","color":"secondary","row":6,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_demo","label":"🏦 Demo payment","color":"secondary","row":7,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_balance","label":"💎 Use balance","color":"secondary","row":11,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_cancel","label":"⬅️ Back","color":"secondary","row":12,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_back_main","label":"🈴 Home","color":"secondary","row":12,"col":1,"is_hidden":false,"action_type":"internal","action_value":"cmd_back_main"},{"id":"btn_intent_provider_nowpayments","label":"🪙 NOWPayments","color":"secondary","row":8,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_stripe","label":"💳 Stripe","color":"secondary","row":8,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_paypal","label":"💳 PayPal","color":"secondary","row":9,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_paytabs","label":"💳 PayTabs","color":"secondary","row":9,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_myfatoorah","label":"💳 MyFatoorah","color":"secondary","row":10,"col":0,"is_hidden":false,"action_type":"system","action_value":null}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_method_select_surcharge','💎 <b>Remaining payment after balance deduction</b>

From the balance: <b>%payment_balance_deduct%</b>
Remaining payment: <b>%payment_remaining%</b>
Select additional payment method:',NULL,NULL,'[{"id":"btn_intent_provider_cryptobot","label":"💎 CryptoBot","color":"secondary","row":0,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_crypto","label":"🪙 Pay USDT","color":"secondary","row":0,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_stars","label":"⭐ Pay with stars","color":"secondary","row":1,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_cards","label":"💳 TG payments","color":"secondary","row":2,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_yookassa_qr","label":"📱 YooKassa","color":"secondary","row":3,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_wata","label":"🌊 WATA","color":"secondary","row":4,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_platega","label":"💸 Platega","color":"secondary","row":5,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_cardlink","label":"🔗 Cardlink","color":"secondary","row":6,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_demo","label":"🏦 Demo payment","color":"secondary","row":7,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_balance","label":"💎 Use balance","color":"secondary","row":11,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_cancel","label":"⬅️ Back","color":"secondary","row":12,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_back_main","label":"🈴 Home","color":"secondary","row":12,"col":1,"is_hidden":false,"action_type":"internal","action_value":"cmd_back_main"},{"id":"btn_intent_provider_nowpayments","label":"🪙 NOWPayments","color":"secondary","row":8,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_stripe","label":"💳 Stripe","color":"secondary","row":8,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_paypal","label":"💳 PayPal","color":"secondary","row":9,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_paytabs","label":"💳 PayTabs","color":"secondary","row":9,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_myfatoorah","label":"💳 MyFatoorah","color":"secondary","row":10,"col":0,"is_hidden":false,"action_type":"system","action_value":null}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_method_select_topup','💰 <b>Top up balance</b>

To be credited: <b>%payment_nominal%</b>
To pay: <b>%payment_amount%</b>
Select payment method:',NULL,NULL,'[{"id":"btn_intent_provider_cryptobot","label":"💎 CryptoBot","color":"secondary","row":0,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_crypto","label":"🪙 Pay USDT","color":"secondary","row":0,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_stars","label":"⭐ Pay with stars","color":"secondary","row":1,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_cards","label":"💳 TG payments","color":"secondary","row":2,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_yookassa_qr","label":"📱 YooKassa","color":"secondary","row":3,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_wata","label":"🌊 WATA","color":"secondary","row":4,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_platega","label":"💸 Platega","color":"secondary","row":5,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_cardlink","label":"🔗 Cardlink","color":"secondary","row":6,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_demo","label":"🏦 Demo payment","color":"secondary","row":7,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_balance","label":"💎 Use balance","color":"secondary","row":11,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_promo","label":"🎟 Enter promotional code","color":"secondary","row":12,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_cancel","label":"⬅️ Back","color":"secondary","row":13,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_back_main","label":"🈴 Home","color":"secondary","row":13,"col":1,"is_hidden":false,"action_type":"internal","action_value":"cmd_back_main"},{"id":"btn_intent_provider_nowpayments","label":"🪙 NOWPayments","color":"secondary","row":8,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_stripe","label":"💳 Stripe","color":"secondary","row":8,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_paypal","label":"💳 PayPal","color":"secondary","row":9,"col":0,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_paytabs","label":"💳 PayTabs","color":"secondary","row":9,"col":1,"is_hidden":false,"action_type":"system","action_value":null},{"id":"btn_intent_provider_myfatoorah","label":"💳 MyFatoorah","color":"secondary","row":10,"col":0,"is_hidden":false,"action_type":"system","action_value":null}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_minimum_unavailable','⚠️ <b>Amount is too small</b>

Minimum amount for the selected method: <b>%payment_minimum%</b>.',NULL,NULL,'[{"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_order_unavailable','⚠️ <b>Payment not found</b>

Open the payment again - the previous invoice may be out of date.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_pending','⏳ <b>Payment has not yet been received</b>

Complete the payment and check again a little later.',NULL,NULL,'[{"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_tariff_select','💳 <b>Select tariff</b>

Select the appropriate tariff:',NULL,NULL,'[{"id": "btn_tariff_items", "label": "💳 %item_name% — %item_price%", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system_collection", "action_value": null}, {"id": "btn_tariff_back", "label": "⬅️ Back", "color": "secondary", "row": 1000, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1000, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('payment_unavailable','⚠️ <b>Payment not available</b>

Please choose another payment method or try again later.',NULL,NULL,'[{"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('prepayment','💳 <b>Buy a key</b>

🔐 <b>What you get:</b>
• Access to multiple servers and protocols
• 1 key = 1 device (simultaneous connection)
• Traffic limit: up to 1 TB per month (reset every 30 days)

⚠️ <b>Important to know:</b>
• No refunds - the service is considered provided upon receipt of the key
• We do not provide any guarantees of uninterrupted operation of the service in the future
• We cannot guarantee that this technology will remain working

<i>By purchasing a key, you agree to these terms.</i>',NULL,NULL,'[{"id": "btn_tariff_items", "label": "💳 %item_name% — %item_price%", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system_collection", "action_value": null}, {"id": "btn_enter_promo", "label": "🎟 Enter promotional code", "color": "secondary", "row": 999, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1000, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('prepayment_unavailable','💳 <b>Buy key</b>

😔 Unfortunately, payment is not available right now.

Try later or contact support.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_applied','✅ <b>Promo code applied</b>

Code: <code>%promo_code%</code>
Discount: <b>%promo_discount%%</b>',NULL,NULL,'[{"id": "btn_promo_return", "label": "💳 Back to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_enter','🎟 <b>Promo code</b>

Send a promotional code or one-time coupon in one message.

Manual entry will replace the promotional code that may have been saved via a promotional link.',NULL,NULL,'[{"id": "btn_promo_return", "label": "⬅️ Back", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_exhausted','⚪ <b>Promotional code has already been used</b>

Return to payment and select another option.',NULL,NULL,'[{"id": "btn_promo_return", "label": "💳 Back to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_expired','⌛ <b>Promo code has expired</b>

Return to payment and select another option.',NULL,NULL,'[{"id": "btn_promo_return", "label": "💳 Back to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_inactive','⚪ <b>Promotional code is inactive</b>

Return to payment and select another option.',NULL,NULL,'[{"id": "btn_promo_return", "label": "💳 Back to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_invalid','⚠️ <b>Incorrect promotional code</b>

Check the entered value and try again.',NULL,NULL,'[{"id": "btn_promo_return", "label": "⬅️ Back", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_link_saved','🎟 <b>Promo code saved</b>

Code <code>%promo_code%</code> will be applied upon payment.',NULL,NULL,'[{"id": "btn_promo_return", "label": "💳 Proceed to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_not_found','❌ <b>Promo code not found</b>

Check the code or return to payment.',NULL,NULL,'[{"id": "btn_promo_return", "label": "⬅️ Back", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_status','%промо_статус_заголовок%

%промо_статус_текст%',NULL,NULL,'[]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('promo_unavailable','⚠️ <b>Promo codes not available</b>

Return to payment and select another option.',NULL,NULL,'[{"id": "btn_promo_return", "label": "💳 Back to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('qr_payment','💳 <b>Payment</b>

%payment_tariff%
💰 Amount: <b>%payment_amount%</b>
%payment_discount_line%
Follow the link or scan the QR code.

<i>The status will be updated automatically; if manual verification is available, use the button below.</i>',NULL,NULL,'[{"id": "btn_intent_open", "label": "💳 Proceed to payment", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_check", "label": "✅ I paid", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_methods", "label": "🔄 Change method", "color": "secondary", "row": 2, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_intent_cancel", "label": "⬅️ Back", "color": "secondary", "row": 3, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 3, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('referral','👥 <b>Referral system</b>

📎 Your referral link:
<code>%referral_link%</code>

━━━━━━━━━━━━━━━
📝 <b>Conditions:</b>
Invited users register using your link. When they pay for a subscription, you receive a referral reward.

━━━━━━━━━━━━━━━
📊 <b>Your statistics:</b>

%referral_stats%',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('renew_payment','💳 <b>Key renewal</b>

🔑 <b>%key(field=name)%</b>
Select tariff:',NULL,NULL,'[{"id": "btn_tariff_items", "label": "💳 %item_name% — %item_price%", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system_collection", "action_value": null}, {"id": "btn_renew_enter_promo", "label": "🎟 Enter promotional code", "color": "secondary", "row": 999, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_tariff_back", "label": "⬅️ Back", "color": "secondary", "row": 1000, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1000, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('renew_payment_unavailable','💳 <b>Key renewal</b>

😔 Payment methods are temporarily unavailable.
Try again later.',NULL,NULL,'[{"id": "btn_renew_back", "label": "⬅️ Back", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 1, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('screen_unavailable','⚠️ <b>Screen unavailable</b>

Return to the main page and try again.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('show_id','🆔 <b>Your Telegram ID</b>

<code>%telegram_id%</code>',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_admin_notification','💬 <b>%support_ticket(field=title)%</b>

👤 User: %support_ticket(field=user_name)%
%support_ticket(field=identity_label)%: <code>%support_ticket(field=identity_id)%</code>
🧵 Dialogue: <code>%support_ticket(field=id)%</code>
%support_ticket(field=assignment)%

Above is the user''s message.',NULL,NULL,'[{"id": "btn_admin_support_reply", "label": "💬 Reply", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_failed','⚠️ <b>Message not sent</b>

Please try again later.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_format_unsupported','💬 <b>Support</b>

Send text or file of any format.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_reply','',NULL,NULL,'[{"id": "btn_support_reply", "label": "💬 Reply", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_reply_start','💬 <b>Reply to support</b>

Send text or a file of any format in one message.',NULL,NULL,'[{"id": "btn_back_main", "label": "❌ Cancel", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_sent','✅ <b>Message sent</b>

The reply will arrive here in the bot.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_start','💬 <b>Support</b>

Send text or file of any format in one message.',NULL,NULL,'[{"id": "btn_back_main", "label": "❌ Cancel", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_status','%поддержка_статус_заголовок%

%поддержка_статус_текст%',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('support_thread_unavailable','❌ <b>Dialogue not found</b>

Start a new support request.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('trial','🎁 <b>Trial subscription</b>

Try VPN for free and evaluate the quality of your connection.

%trial_offer%

Click the button below to activate your trial access.

%trial_eligibility%',NULL,NULL,'[{"id": "btn_activate_trial", "label": "✅ Activate", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "system", "action_value": null}, {"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 1, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,CURRENT_TIMESTAMP,NULL,'[]','[]','core');
INSERT INTO "pages" VALUES('trial_already_used','🎁 <b>Trial period unavailable</b>

This trial offer is no longer available for your account.',NULL,NULL,'[{"id": "btn_back_main", "label": "🈴 Home", "color": "secondary", "row": 0, "col": 0, "is_hidden": false, "action_type": "internal", "action_value": "cmd_back_main"}]',NULL,NULL,NULL,NULL,NULL,'[]','[]','core');
CREATE TABLE panel_identity_renames (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        key_id INTEGER NOT NULL REFERENCES vpn_keys(id) ON DELETE CASCADE,
        user_id INTEGER NOT NULL REFERENCES users(id),
        server_id INTEGER NOT NULL REFERENCES servers(id),
        old_email TEXT NOT NULL, new_email TEXT NOT NULL, sub_id TEXT NOT NULL,
        snapshot_json TEXT, state TEXT NOT NULL DEFAULT 'pending'
            CHECK(state IN ('pending', 'running', 'done')),
        attempts INTEGER NOT NULL DEFAULT 0, next_attempt_at INTEGER NOT NULL DEFAULT 0,
        error_code TEXT, created_at INTEGER NOT NULL, completed_at INTEGER
    );
CREATE TABLE payment_auto_checks (
            order_id TEXT PRIMARY KEY,
            provider_id TEXT NOT NULL,
            state TEXT NOT NULL DEFAULT 'active'
                CHECK (state IN (
                    'active', 'provider_succeeded', 'completed',
                    'canceled', 'exhausted', 'completion_failed'
                )),
            started_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            next_check_at TIMESTAMP,
            last_check_at TIMESTAMP,
            check_attempts INTEGER NOT NULL DEFAULT 0,
            completion_attempts INTEGER NOT NULL DEFAULT 0,
            last_error TEXT,
            updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (order_id) REFERENCES payments(order_id) ON DELETE CASCADE
        );
CREATE TABLE payment_effects (
            order_id TEXT NOT NULL,
            effect_name TEXT NOT NULL,
            status TEXT NOT NULL DEFAULT 'started'
                CHECK (status IN ('started', 'completed', 'failed')),
            metadata_json TEXT NOT NULL DEFAULT '{}',
            attempts INTEGER NOT NULL DEFAULT 1,
            last_error TEXT,
            created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            completed_at TIMESTAMP,
            PRIMARY KEY (order_id, effect_name),
            FOREIGN KEY (order_id) REFERENCES payments(order_id) ON DELETE CASCADE
        );
CREATE TABLE payment_offers (
            id TEXT PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id),
            payload_json TEXT NOT NULL, quote_json TEXT NOT NULL,
            created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL,
            order_id TEXT REFERENCES payments(order_id)
        );
CREATE TABLE payment_order_terms (
            order_id TEXT PRIMARY KEY REFERENCES payments(order_id),
            version INTEGER NOT NULL CHECK(version = 1),
            source TEXT NOT NULL CHECK(source IN ('telegram','site','mini_app','system')),
            tariff_json TEXT NOT NULL
        , pricing_json TEXT);
CREATE TABLE payment_provider_orders (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            order_id TEXT NOT NULL UNIQUE,
            provider_id TEXT NOT NULL,
            payment_type TEXT NOT NULL,
            provider_payment_id TEXT,
            payment_url TEXT,
            status TEXT NOT NULL DEFAULT 'pending',
            metadata_json TEXT,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, purpose TEXT, charge_amount TEXT, charge_currency TEXT,
            FOREIGN KEY (order_id) REFERENCES payments(order_id) ON DELETE CASCADE
        );
CREATE TABLE payment_referral_effects (
            order_id TEXT NOT NULL,
            level INTEGER NOT NULL,
            referrer_id INTEGER NOT NULL,
            payer_id INTEGER NOT NULL,
            reward_cents INTEGER NOT NULL DEFAULT 0,
            reward_days INTEGER NOT NULL DEFAULT 0,
            created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, reward_currency TEXT NOT NULL DEFAULT 'RUB', reward_minor INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (order_id, level),
            FOREIGN KEY (order_id) REFERENCES payments(order_id) ON DELETE CASCADE
        );
CREATE TABLE "payments" (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            vpn_key_id INTEGER,
            user_id INTEGER NOT NULL,
            tariff_id INTEGER,
            order_id TEXT NOT NULL UNIQUE,
            payment_type TEXT,
            period_days INTEGER,
            status TEXT DEFAULT 'paid',
            paid_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            promo_code_id INTEGER,
            promo_code TEXT,
            discount_percent INTEGER DEFAULT 0,
            is_promo_free INTEGER DEFAULT 0,
            intent_version INTEGER NOT NULL DEFAULT 1,
            purpose TEXT NOT NULL,
            purpose_data_json TEXT NOT NULL DEFAULT '{}',
            charge_amount TEXT,
            charge_currency TEXT,
            rate_snapshot_json TEXT NOT NULL DEFAULT '{}',
            description TEXT,
            success_target_json TEXT NOT NULL DEFAULT '{}',
            cancel_target_json TEXT NOT NULL DEFAULT '{}',
            fulfillment_status TEXT NOT NULL DEFAULT 'pending',
            fulfillment_attempts INTEGER NOT NULL DEFAULT 0,
            fulfillment_started_at TIMESTAMP,
            fulfillment_last_error TEXT,
            provider_confirmed_at TIMESTAMP,
            fulfilled_at TIMESTAMP,
            created_at TIMESTAMP,
            base_currency TEXT NOT NULL DEFAULT 'RUB',
            nominal_amount_minor INTEGER NOT NULL DEFAULT 0,
            payable_amount_minor INTEGER NOT NULL DEFAULT 0,
            balance_deduct_minor INTEGER NOT NULL DEFAULT 0,
            origin_extension_id TEXT,
            origin_context_version INTEGER,
            origin_context_json TEXT NOT NULL DEFAULT '{}',
            origin_workflow_id TEXT,
            origin_completion_handler TEXT, cancellation_source TEXT CHECK (cancellation_source IN ('provider', 'local')),
            FOREIGN KEY (vpn_key_id) REFERENCES vpn_keys(id),
            FOREIGN KEY (user_id) REFERENCES users(id),
            FOREIGN KEY (tariff_id) REFERENCES tariffs(id)
        );
CREATE TABLE promo_codes (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            type TEXT NOT NULL CHECK (type IN ('promo', 'coupon')),
            code TEXT NOT NULL UNIQUE,
            discount_percent INTEGER NOT NULL DEFAULT 0
                CHECK (discount_percent >= 0 AND discount_percent <= 100),
            expires_at TIMESTAMP,
            is_active INTEGER NOT NULL DEFAULT 1,
            activation_limit INTEGER,
            usage_count INTEGER NOT NULL DEFAULT 0,
            source TEXT NOT NULL DEFAULT 'manual',
            issued_to_user_id INTEGER,
            created_by_admin_id INTEGER,
            snapshot_discount_percent INTEGER,
            snapshot_lifetime_days INTEGER,
            snapshot_generated_at TIMESTAMP,
            note TEXT,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            FOREIGN KEY (issued_to_user_id) REFERENCES users(id) ON DELETE SET NULL
        );
CREATE TABLE promo_link_visits (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            promo_code_id INTEGER NOT NULL,
            code TEXT NOT NULL,
            user_id INTEGER,
            telegram_id INTEGER NOT NULL,
            start_param TEXT NOT NULL,
            converted_order_id TEXT,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            converted_at TIMESTAMP,
            FOREIGN KEY (promo_code_id) REFERENCES promo_codes(id) ON DELETE CASCADE,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE SET NULL
        );
CREATE TABLE promo_redemptions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            promo_code_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            order_id TEXT NOT NULL,
            code TEXT NOT NULL,
            discount_percent INTEGER NOT NULL,
            status TEXT NOT NULL DEFAULT 'reserved'
                CHECK (status IN ('reserved', 'applied', 'canceled')),
            payment_type TEXT,
            action TEXT,
            original_amount INTEGER NOT NULL DEFAULT 0,
            discount_amount INTEGER NOT NULL DEFAULT 0,
            final_amount INTEGER NOT NULL DEFAULT 0,
            amount_unit TEXT NOT NULL DEFAULT 'cents',
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            applied_at TIMESTAMP,
            FOREIGN KEY (promo_code_id) REFERENCES promo_codes(id) ON DELETE CASCADE,
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
CREATE TABLE referral_levels (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            level_number INTEGER NOT NULL UNIQUE,
            percent INTEGER NOT NULL,
            enabled INTEGER DEFAULT 1
        );
INSERT INTO "referral_levels" VALUES(1,1,10,1);
INSERT INTO "referral_levels" VALUES(2,2,5,0);
INSERT INTO "referral_levels" VALUES(3,3,2,0);
CREATE TABLE referral_stats (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            referrer_id INTEGER NOT NULL,
            referral_id INTEGER NOT NULL,
            level INTEGER NOT NULL,
            total_payments_count INTEGER DEFAULT 0,
            total_reward_cents INTEGER DEFAULT 0,
            total_reward_days INTEGER DEFAULT 0, reward_currency TEXT NOT NULL DEFAULT 'RUB', total_reward_minor INTEGER NOT NULL DEFAULT 0,
            FOREIGN KEY (referrer_id) REFERENCES users(id),
            FOREIGN KEY (referral_id) REFERENCES users(id),
            UNIQUE (referrer_id, referral_id, level)
        );
CREATE TABLE schema_version (
            version INTEGER NOT NULL
        );
INSERT INTO "schema_version" VALUES(134);
CREATE TABLE semantic_action_contexts (
            token TEXT PRIMARY KEY,
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            owner_extension_id TEXT NOT NULL,
            action TEXT NOT NULL,
            schema_version INTEGER NOT NULL,
            payload_json TEXT NOT NULL DEFAULT '{}',
            workflow_id TEXT NOT NULL,
            completion_handler TEXT,
            state TEXT NOT NULL DEFAULT 'active'
                CHECK(state IN ('active', 'consumed', 'canceled', 'expired')),
            order_id TEXT REFERENCES payments(order_id) ON DELETE SET NULL,
            expires_at TIMESTAMP NOT NULL,
            created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            consumed_at TIMESTAMP,
            UNIQUE(owner_extension_id, workflow_id),
            CHECK(LENGTH(TRIM(token)) > 0),
            CHECK(LENGTH(TRIM(owner_extension_id)) > 0),
            CHECK(LENGTH(TRIM(action)) > 0),
            CHECK(schema_version > 0),
            CHECK(LENGTH(TRIM(workflow_id)) > 0),
            CHECK(completion_handler IS NULL OR LENGTH(TRIM(completion_handler)) > 0)
        );
CREATE TABLE server_groups (
            server_id INTEGER NOT NULL REFERENCES servers(id) ON DELETE CASCADE,
            group_id  INTEGER NOT NULL REFERENCES tariff_groups(id) ON DELETE CASCADE,
            PRIMARY KEY (server_id, group_id)
        );
CREATE TABLE "servers" (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            host TEXT NOT NULL,
            port INTEGER NOT NULL,
            web_base_path TEXT NOT NULL,
            login TEXT NOT NULL,
            password TEXT NOT NULL,
            is_active INTEGER DEFAULT 1,
            protocol TEXT DEFAULT 'https',
            api_token TEXT,
            panel_version TEXT,
            panel_checked_at TEXT
        , inbound_group_id INTEGER
            CHECK (
                inbound_group_id IS NULL
                OR (
                    TYPEOF(inbound_group_id) = 'integer'
                    AND inbound_group_id > 0
                )
            ));
CREATE TABLE settings (
            key TEXT PRIMARY KEY,
            value TEXT
        );
INSERT INTO "settings" VALUES('account_name_pool','["Vigorous raccoon", "Jet Bobber", "Elusive cat", "Mighty loaf", "Vigorous vegetable", "Turbocharged hamster", "Crazy dumpling", "Space carp", "Armor-piercing zucchini", "Atomic cucumber", "Supersonic goose", "Charged Badger"]');
INSERT INTO "settings" VALUES('base_currency','RUB');
INSERT INTO "settings" VALUES('broadcast_config_revision','0');
INSERT INTO "settings" VALUES('broadcast_filter','[]');
INSERT INTO "settings" VALUES('broadcast_filter_contract_version','2');
INSERT INTO "settings" VALUES('broadcast_in_progress','0');
INSERT INTO "settings" VALUES('broadcast_style_profile','{"schema_version":1,"tone":"friendly_professional","address":"polite_you","emoji_level":"medium","length":"compact","headline":"emoji_bold","paragraphs":"short","cta":"direct_calm","use_lists":true,"custom_instructions":""}');
INSERT INTO "settings" VALUES('cardlink_api_token','');
INSERT INTO "settings" VALUES('cardlink_enabled','0');
INSERT INTO "settings" VALUES('cardlink_shop_id','');
INSERT INTO "settings" VALUES('cards_currency','RUB');
INSERT INTO "settings" VALUES('cards_enabled','0');
INSERT INTO "settings" VALUES('cards_provider_token','');
INSERT INTO "settings" VALUES('cards_yookassa_receipt','1');
INSERT INTO "settings" VALUES('coupon_auto_discount_percent','10');
INSERT INTO "settings" VALUES('coupon_auto_enabled','0');
INSERT INTO "settings" VALUES('coupon_auto_lifetime_days','90');
INSERT INTO "settings" VALUES('coupon_lapsed_delay_days','7');
INSERT INTO "settings" VALUES('coupon_lapsed_discount_percent','10');
INSERT INTO "settings" VALUES('coupon_lapsed_enabled','0');
INSERT INTO "settings" VALUES('coupon_lapsed_enabled_since','');
INSERT INTO "settings" VALUES('coupon_lapsed_lifetime_days','90');
INSERT INTO "settings" VALUES('crypto_enabled','0');
INSERT INTO "settings" VALUES('crypto_item_url','');
INSERT INTO "settings" VALUES('crypto_secret_key','');
INSERT INTO "settings" VALUES('cryptobot_api_token','');
INSERT INTO "settings" VALUES('cryptobot_enabled','0');
INSERT INTO "settings" VALUES('custom_extensions_enabled','0');
INSERT INTO "settings" VALUES('custom_payment_webhooks_enabled','0');
INSERT INTO "settings" VALUES('custom_payment_webhooks_host','127.0.0.1');
INSERT INTO "settings" VALUES('custom_payment_webhooks_path_prefix','/custom-payment-webhook');
INSERT INTO "settings" VALUES('custom_payment_webhooks_port','8088');
INSERT INTO "settings" VALUES('daily_tasks_time','03:00');
INSERT INTO "settings" VALUES('demo_payment_enabled','0');
INSERT INTO "settings" VALUES('device_limit_mode','ip');
INSERT INTO "settings" VALUES('display_timezone','Europe/Moscow');
INSERT INTO "settings" VALUES('expired_key_deletion_notifications_enabled','1');
INSERT INTO "settings" VALUES('expired_key_panel_cleanup_delay_days','0');
INSERT INTO "settings" VALUES('expired_key_retention_days','30');
INSERT INTO "settings" VALUES('key_name_prefix','Key');
INSERT INTO "settings" VALUES('my_keys_item_template','🔑 <b>%key(field=name)%</b>
%key(field=status)% · %key(field=traffic)%
📅 Until %key(field=expires_at)%
📍 %key(field=server)%');
INSERT INTO "settings" VALUES('myfatoorah_api_token','');
INSERT INTO "settings" VALUES('myfatoorah_currency','');
INSERT INTO "settings" VALUES('myfatoorah_enabled','0');
INSERT INTO "settings" VALUES('myfatoorah_region','');
INSERT INTO "settings" VALUES('notification_days','3');
INSERT INTO "settings" VALUES('notification_text','⚠️ <b>Your VPN key %ключ_имя% is about to expire!</b>

In %ключ_дней_до_окончания% days your key will expire.

Renew your subscription to keep access to your VPN without interruption!');
INSERT INTO "settings" VALUES('nowpayments_api_key','');
INSERT INTO "settings" VALUES('nowpayments_email','');
INSERT INTO "settings" VALUES('nowpayments_enabled','0');
INSERT INTO "settings" VALUES('nowpayments_password','');
INSERT INTO "settings" VALUES('payment_admin_visible_cardlink','1');
INSERT INTO "settings" VALUES('payment_admin_visible_cards','1');
INSERT INTO "settings" VALUES('payment_admin_visible_crypto','0');
INSERT INTO "settings" VALUES('payment_admin_visible_cryptobot','1');
INSERT INTO "settings" VALUES('payment_admin_visible_demo','1');
INSERT INTO "settings" VALUES('payment_admin_visible_myfatoorah','1');
INSERT INTO "settings" VALUES('payment_admin_visible_nowpayments','1');
INSERT INTO "settings" VALUES('payment_admin_visible_paypal','1');
INSERT INTO "settings" VALUES('payment_admin_visible_paytabs','1');
INSERT INTO "settings" VALUES('payment_admin_visible_platega','1');
INSERT INTO "settings" VALUES('payment_admin_visible_stars','1');
INSERT INTO "settings" VALUES('payment_admin_visible_stripe','1');
INSERT INTO "settings" VALUES('payment_admin_visible_wata','1');
INSERT INTO "settings" VALUES('payment_admin_visible_yookassa_qr','0');
INSERT INTO "settings" VALUES('paypal_client_id','');
INSERT INTO "settings" VALUES('paypal_client_secret','');
INSERT INTO "settings" VALUES('paypal_enabled','0');
INSERT INTO "settings" VALUES('paypal_environment','live');
INSERT INTO "settings" VALUES('paytabs_enabled','0');
INSERT INTO "settings" VALUES('paytabs_profile_id','');
INSERT INTO "settings" VALUES('paytabs_region','');
INSERT INTO "settings" VALUES('paytabs_server_key','');
INSERT INTO "settings" VALUES('platega_enabled','0');
INSERT INTO "settings" VALUES('platega_merchant_id','');
INSERT INTO "settings" VALUES('platega_secret','');
INSERT INTO "settings" VALUES('referral_attribution_window_hours','0');
INSERT INTO "settings" VALUES('referral_enabled','0');
INSERT INTO "settings" VALUES('referral_new_ref_notification_text','👥 <b>New referral</b>

A user registered using your link.

👤 Name: <b>%реферал_имя%</b>
🔗 Login: %реферал_логин%
📊 Level: <b>%реферальный_уровень%</b>');
INSERT INTO "settings" VALUES('referral_new_ref_notifications_enabled','0');
INSERT INTO "settings" VALUES('referral_notification_levels','1');
INSERT INTO "settings" VALUES('referral_purchase_notification_text','💳 <b>Purchase by a referral</b>

User <b>%покупатель_имя%</b> (%покупатель_логин%) paid for a tariff.

🎫 Tariff: <b>%платеж_тариф%</b>
💵 Amount: <b>%платеж_сумма%</b>
⏳ Term: <b>%платеж_срок%</b>
🎁 Your bonus: <b>%реферальное_вознаграждение%</b>
📊 Level: <b>%реферальный_уровень%</b>');
INSERT INTO "settings" VALUES('referral_purchase_notifications_enabled','0');
INSERT INTO "settings" VALUES('referral_reward_type','days');
INSERT INTO "settings" VALUES('stablecoin_rub_rate','95');
INSERT INTO "settings" VALUES('star_rub_rate','1.235');
INSERT INTO "settings" VALUES('stars_enabled','0');
INSERT INTO "settings" VALUES('stripe_enabled','0');
INSERT INTO "settings" VALUES('stripe_secret_key','');
INSERT INTO "settings" VALUES('support_claim_cleanup_mode','remove_button');
INSERT INTO "settings" VALUES('telegram_link_domain','t.me');
INSERT INTO "settings" VALUES('traffic_notification_text','⚠️ Key <b>%ключ_имя%</b> has %ключ_трафик_процент_остатка%% of traffic left (%ключ_трафик_использовано% of %ключ_трафик_лимит%)');
INSERT INTO "settings" VALUES('trial_usage_scope','once_per_user');
INSERT INTO "settings" VALUES('update_blocked','0');
INSERT INTO "settings" VALUES('update_check_time','12:00');
INSERT INTO "settings" VALUES('update_notifications_enabled','1');
INSERT INTO "settings" VALUES('usd_rub_rate','9500');
INSERT INTO "settings" VALUES('wata_enabled','0');
INSERT INTO "settings" VALUES('wata_jwt_token','');
INSERT INTO "settings" VALUES('web_bot_id','');
INSERT INTO "settings" VALUES('web_bot_username','');
INSERT INTO "settings" VALUES('web_enabled','0');
INSERT INTO "settings" VALUES('web_listen_port','18764');
INSERT INTO "settings" VALUES('web_public_origin','');
INSERT INTO "settings" VALUES('web_telegram_login_enabled','0');
INSERT INTO "settings" VALUES('web_ui_preset','clear');
INSERT INTO "settings" VALUES('web_ui_sync_interval_seconds','300');
INSERT INTO "settings" VALUES('web_ui_theme','light');
INSERT INTO "settings" VALUES('web_verification_enabled','0');
INSERT INTO "settings" VALUES('web_verification_method','ucaller');
INSERT INTO "settings" VALUES('web_verification_smsaero_api_key','');
INSERT INTO "settings" VALUES('web_verification_smsaero_email','');
INSERT INTO "settings" VALUES('web_verification_smsaero_mobile_sign','');
INSERT INTO "settings" VALUES('web_verification_smsaero_sms_sign','');
INSERT INTO "settings" VALUES('web_verification_ucaller_secret_key','');
INSERT INTO "settings" VALUES('web_verification_ucaller_service_id','');
INSERT INTO "settings" VALUES('yadreno_admin_core_changes_enabled','0');
INSERT INTO "settings" VALUES('yookassa_qr_enabled','0');
INSERT INTO "settings" VALUES('yookassa_secret_key','');
INSERT INTO "settings" VALUES('yookassa_shop_id','');
INSERT INTO "settings" VALUES('installation_language','en');
CREATE TABLE subscription_bindings (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            host_key_id INTEGER NOT NULL
                REFERENCES vpn_keys(id) ON DELETE CASCADE,
            component_key_id INTEGER NOT NULL
                REFERENCES vpn_keys(id) ON DELETE CASCADE,
            source_namespace TEXT NOT NULL DEFAULT 'core',
            source_reference TEXT,
            managed_token TEXT NOT NULL UNIQUE,
            created_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            UNIQUE(host_key_id, component_key_id),
            CHECK(host_key_id <> component_key_id),
            CHECK(LENGTH(TRIM(source_namespace)) > 0),
            CHECK(LENGTH(TRIM(managed_token)) > 0)
        );
CREATE TABLE subscription_composition_sync (
            host_key_id INTEGER PRIMARY KEY
                REFERENCES vpn_keys(id) ON DELETE CASCADE,
            state TEXT NOT NULL DEFAULT 'pending'
                CHECK(state IN ('pending', 'synced', 'retrying', 'blocked')),
            desired_revision INTEGER NOT NULL DEFAULT 0,
            applied_revision INTEGER NOT NULL DEFAULT 0,
            applied_tokens_json TEXT NOT NULL DEFAULT '[]',
            applied_host_fingerprint TEXT,
            attempts INTEGER NOT NULL DEFAULT 0,
            next_attempt_at TIMESTAMP,
            lease_until TIMESTAMP,
            lease_owner_token TEXT,
            last_attempt_at TIMESTAMP,
            last_error_code TEXT,
            updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            CHECK(desired_revision >= 0),
            CHECK(applied_revision >= 0),
            CHECK(attempts >= 0)
        );
CREATE TABLE support_admin_notifications (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            thread_id INTEGER NOT NULL,
            admin_telegram_id INTEGER NOT NULL,
            card_message_id INTEGER,
            copy_message_id INTEGER,
            is_active INTEGER NOT NULL DEFAULT 1,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, support_message_id INTEGER REFERENCES support_messages(id) ON DELETE CASCADE,
            FOREIGN KEY (thread_id) REFERENCES support_threads(id) ON DELETE CASCADE
        );
CREATE TABLE "support_messages" (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            thread_id INTEGER NOT NULL,
            sender_type TEXT NOT NULL CHECK (sender_type IN ('user', 'admin')),
            sender_telegram_id INTEGER,
            recipient_telegram_id INTEGER,
            text_html TEXT NOT NULL DEFAULT '',
            media_type TEXT,
            media_file_id TEXT,
            source_chat_id INTEGER,
            source_message_id INTEGER,
            origin_type TEXT NOT NULL DEFAULT 'telegram'
                CHECK (origin_type IN ('telegram', 'extension')),
            origin_extension_id TEXT,
            origin_operation_key TEXT,
            delivered_message_id INTEGER,
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, uploaded_file_id TEXT,
            CHECK (
                (
                    origin_type = 'telegram'
                    AND sender_telegram_id IS NOT NULL
                    AND source_chat_id IS NOT NULL
                    AND source_message_id IS NOT NULL
                    AND origin_extension_id IS NULL
                    AND origin_operation_key IS NULL
                )
                OR (
                    origin_type = 'extension'
                    AND origin_extension_id IS NOT NULL
                    AND LENGTH(TRIM(origin_extension_id)) > 0
                    AND origin_operation_key IS NOT NULL
                    AND LENGTH(TRIM(origin_operation_key)) > 0
                )
            ),
            FOREIGN KEY (thread_id) REFERENCES support_threads(id) ON DELETE CASCADE
        );
CREATE TABLE "support_threads" (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            user_telegram_id INTEGER ,
            initiator_type TEXT NOT NULL CHECK (initiator_type IN ('user', 'admin')),
            initiator_admin_id INTEGER,
            assigned_admin_id INTEGER,
            status TEXT NOT NULL DEFAULT 'open',
            created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            last_message_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, channel TEXT NOT NULL DEFAULT 'telegram',
            FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE
        );
CREATE TABLE tariff_groups (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            sort_order INTEGER DEFAULT 1,
            monthly_traffic_reset_enabled INTEGER NOT NULL DEFAULT 0
                CHECK (monthly_traffic_reset_enabled IN (0, 1)),
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP
        , subscription_parent_group_id INTEGER REFERENCES tariff_groups(id) ON DELETE SET NULL);
INSERT INTO "tariff_groups" VALUES(1,'Main',1,0,CURRENT_TIMESTAMP,NULL);
CREATE TABLE "tariffs" (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            duration_days INTEGER NOT NULL,
            display_order INTEGER DEFAULT 0,
            is_active INTEGER DEFAULT 1,
            traffic_limit_gb INTEGER DEFAULT 0,
            group_id INTEGER DEFAULT 1,
            max_ips INTEGER DEFAULT 1,
            system_type TEXT,
            price_minor INTEGER NOT NULL DEFAULT 0
        );
INSERT INTO "tariffs" VALUES(1,'Admin Tariff',0,999,0,0,1,1,'admin_custom',0);
CREATE TABLE telegram_login_challenges (
        browser_hash TEXT PRIMARY KEY, nonce_hash TEXT NOT NULL, expires_at INTEGER NOT NULL
    );
CREATE TABLE trial_activations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            offer_id INTEGER,
            tariff_id INTEGER,
            group_id INTEGER,
            vpn_key_id INTEGER REFERENCES vpn_keys(id) ON DELETE SET NULL,
            payment_id INTEGER REFERENCES payments(id) ON DELETE SET NULL,
            legacy_global_block INTEGER NOT NULL DEFAULT 0
                CHECK (legacy_global_block IN (0, 1)),
            activated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
CREATE TABLE trial_offers (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            tariff_id INTEGER REFERENCES tariffs(id) ON DELETE RESTRICT,
            is_primary INTEGER NOT NULL DEFAULT 0
                CHECK (is_primary IN (0, 1)),
            is_enabled INTEGER NOT NULL DEFAULT 1
                CHECK (is_enabled IN (0, 1)),
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
            CHECK (is_primary = 1 OR tariff_id IS NOT NULL)
        );
INSERT INTO "trial_offers" VALUES(1,NULL,1,0,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP);
CREATE TABLE user_ui_texts (
            text_key TEXT PRIMARY KEY,
            text_default TEXT NOT NULL,
            text_custom TEXT,
            text_format TEXT NOT NULL CHECK (text_format IN ('html', 'plain', 'button')),
            description TEXT NOT NULL,
            updated_at TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP
        );
INSERT INTO "user_ui_texts" VALUES('account.merge.balance_reason','Balance transfer when merging accounts',NULL,'plain','Balance history description of an account transfer.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.merge_prompt','🔗 <b>Merging accounts</b>

Your account in this bot linked to Telegram (No. %target_account_id%) will become the main account. Your balance, subscriptions and phone number %phone% will be transferred to it. The phone number and password from the transferred account will replace the existing website login credentials. Confirm the merge, then complete it in the original website tab.',NULL,'html','Confirm transfer into the existing Telegram owner.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.prompt','🔗 <b>Telegram linking</b>

Confirm linking to account No. %account_id%. Then return to the site and complete the linking there.',NULL,'html','Explicit Telegram confirmation for an existing site account.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.button.confirm','✅ Link Telegram',NULL,'button','Confirm the Telegram side of an account link.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.button.cancel','❌ Cancel',NULL,'button','Cancel this account link request.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.confirmed','🔗 <b>Telegram confirmed</b>

Return to the original website tab and complete the linking.',NULL,'html','Telegram confirmation succeeded; the originating web session must finish.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.cancelled','🔗 <b>Linking canceled</b>

Accounts have not been changed.',NULL,'html','The unused account link was cancelled.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.invalid','🔗 <b>Link is invalid</b>

Start linking again on the site.',NULL,'html','An expired, consumed or invalid account link.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.conflict','🔗 <b>Failed to link Telegram</b>

The linking details has changed. Start linking again on the site. Accounts have not been changed.',NULL,'html','The link no longer matches the confirmed accounts.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('account.link.unavailable','🔗 <b>Linking is temporarily unavailable</b>

Please try again later.',NULL,'html','The account link service is temporarily unavailable.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('payment.invoice.purchase_description','Payment for the tariff “%tariff_name%” (%days%).',NULL,'plain','Telegram invoice description for a new key purchase.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('payment.invoice.renewal_description','Key extension "%key_name%": "%tariff_name%".',NULL,'plain','Telegram invoice description for an existing key renewal.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('payment.invoice.topup_description','Top up your balance by %amount% %currency%.',NULL,'plain','Telegram invoice description for a balance top-up.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('payment.invoice.pay_button','💳 Pay %amount%',NULL,'button','Native Telegram invoice pay button label.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('payment.invoice.change_method_button','🔄 Change method',NULL,'button','Button label for returning from an invoice to payment methods.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('payment.invoice.stale_error','The invoice is out of date or does not correspond to the selected payment.',NULL,'plain','Pre-checkout error shown for an obsolete or mismatched invoice.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('format.days_short','%days% d',NULL,'plain','Compact day-count format shared by user-facing runtime data.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('format.time_left','%days% d, %hours% h, %minutes% min.',NULL,'plain','Remaining key duration in complete days, hours and minutes.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('format.duration_unlimited','No expiration',NULL,'plain','Display value shared by user-facing screens for an unlimited duration.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('format.traffic_gb','%gb% GB',NULL,'plain','Compact gigabyte limit shared by user-facing runtime data.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('tariff.price_unset','Price not set',NULL,'plain','Fallback display value when an administrator did not configure a tariff price.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.status.active','🟢',NULL,'plain','Display status for an active VPN key.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.status.expired','🔴',NULL,'plain','Display status for an expired VPN key.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.status.traffic_exhausted','🔴',NULL,'plain','Display status for a VPN key with exhausted traffic.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.traffic.needs_setup','⚠️ Requires configuration',NULL,'plain','Traffic display before a VPN key is configured on a server.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.traffic.unlimited','Unlimited',NULL,'plain','Traffic limit display for an unlimited VPN key.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.traffic.used_unlimited','%used% (unlimited)',NULL,'plain','Used traffic display for an unlimited VPN key.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.traffic.limited','%used% of %limit% (%percent%%)',NULL,'plain','Used traffic display for a limited VPN key.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.tariff.custom','Individual tariff',NULL,'plain','User-facing tariff name for a key issued through the protected admin plan.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.devices.item','<b>%index%. %model%</b>
OS: %os%
Application: %user_agent%
First connection: %first_seen%
Last connection: %last_seen%',NULL,'html','One registered device row on the key devices page.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.devices.empty','There are no devices associated with this key yet.',NULL,'html','Empty state on the key devices page.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.devices.load_error','⚠️ Failed to get device list. Please try again later.',NULL,'html','Panel read error shown on the key devices page.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.devices.unknown','not specified',NULL,'plain','Fallback for absent device metadata.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.devices.deleted','Device removed',NULL,'plain','Callback notice after deleting one registered device.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.devices.delete_error','Failed to remove device',NULL,'plain','Callback error after a failed device deletion.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('trial.offer.summary','📋 <b>%tariff%</b>
📂 Group: %group%
⏳ Term: %duration%
📊 Traffic: %traffic%
📱 Devices: %device_limit%',NULL,'html','User-facing summary of the selected trial offer.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('trial.eligibility.once_per_user','<i>The trial period is provided once per account.</i>',NULL,'html','Eligibility note when only one trial is allowed per user.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('trial.eligibility.once_per_group','<i>You can activate one trial period in each tariff group.</i>',NULL,'html','Eligibility note when one trial is allowed in every tariff group.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.history.operation_with_days','   • %date%: %operation% (%days%)',NULL,'html','Key operation history row that includes a day count.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.history.operation','   • %date%: %operation%',NULL,'html','Key operation history row without a day count.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.history.payment','   • %date%: %payment_type% (%amount%)',NULL,'html','Payment row in key operation history.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.history.promo_suffix',', 🎟 %promo_code%',NULL,'plain','Optional promo-code suffix in key operation history.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.deleted_list.item','• <b>%name%</b>',NULL,'html','One key-name row in the grouped expired-key deletion notification.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.deleted_list.more','• … and <b>%count%</b> more',NULL,'html','Overflow row in the grouped expired-key deletion notification.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('referral.no_levels','There are no active referral program levels yet.',NULL,'html','Referral page fragment shown when no reward levels are configured.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('referral.level_row','✅ Level %level% (%percent%%): %referrals_count% people. — %earned%',NULL,'html','One repeated reward-level row on the referral page.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('referral.balance_line','💰 <b>Your balance:</b> %balance%',NULL,'html','Optional current-balance line on the referral page.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('payment.quote.promo_line','🎟 Promo code: <b>%promo_code%</b> (-%discount%%)',NULL,'html','Promo discount line shared by payment quote screens.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('payment.quote.price_line','💵 Price: <s>%old_price%</s> → <b>%new_price%</b>',NULL,'html','Original and discounted price line shared by payment quote screens.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('promo.auto_coupon','🎫 <b>Coupon for your next purchase</b>

Discount: <b>%discount_percent%%</b>
<pre>%promo_code%</pre>',NULL,'html','Coupon fragment generated automatically after an eligible payment.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.action_dispatcher.dispatch_core_action.1','⚠️ Action not available',NULL,'plain','Core interface: action_dispatcher / dispatch_core_action',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.action_dispatcher.dispatch_core_action.2','⚠️ Action failed',NULL,'plain','Core interface: action_dispatcher / dispatch_core_action',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.action_dispatcher.dispatch_core_action.3','⚠️ Action is temporarily unavailable',NULL,'plain','Core interface: action_dispatcher / dispatch_core_action',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.action_dispatcher.redirect_to_extension_action.1','⚠️ Extension action is not available',NULL,'plain','Core interface: action_dispatcher / _redirect_to_extension_action',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.action_dispatcher.apply_extension_callback_result.1','⚠️ Page unavailable',NULL,'plain','Core interface: action_dispatcher / apply_extension_callback_result',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.action_dispatcher.apply_extension_callback_result.2','⚠️ Route unavailable',NULL,'plain','Core interface: action_dispatcher / apply_extension_callback_result',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.page_flow.run_page_guards.1','⚠️ Page is temporarily unavailable',NULL,'plain','Core interface: page_flow / run_page_guards',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.page_flow.not_banned_guard.1','⛔ Access blocked',NULL,'plain','Core interface: page_flow / _not_banned_guard',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.page_flow.referral_enabled_guard.1','❌ Referral system is not available',NULL,'plain','Core interface: page_flow / _referral_enabled_guard',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('interface.policy_registry.apply_pricing_policies.1','Payment method is not available due to extension rules.',NULL,'plain','Core interface: policy_registry / apply_pricing_policies',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('support.button.contact','💬 Write to support',NULL,'button','Open the configured support link.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('support.button.reply','💬 Reply',NULL,'button','Reply in the support conversation.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('navigation.home','🈴 Home',NULL,'button','Return to the user home page.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('navigation.cancel','❌ Cancel',NULL,'button','Cancel user input.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('tariff.missing','⚠️ The tariff you paid for could not be found or has been deleted. Contact support for help.',NULL,'html','The selected tariff is no longer available.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.name.draft','Key #%key_id% (Not configured)',NULL,'plain','Default display name for an unnamed key.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('key.name.default','Key #%key_id%',NULL,'plain','Default display name for an unnamed key.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('balance.reason.payment','Balance deduction for payment',NULL,'plain','Default history reason for a payment-funded balance top-up.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('reward.reason.promotion','Promo reward',NULL,'plain','Default history reason for an unlabeled promotion reward.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('command.start','Start',NULL,'plain','Telegram menu description for /start.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('command.mykeys','My keys',NULL,'plain','Telegram menu description for /mykeys.',CURRENT_TIMESTAMP);
INSERT INTO "user_ui_texts" VALUES('command.help','Help',NULL,'plain','Telegram menu description for /help.',CURRENT_TIMESTAMP);
CREATE TABLE "users" (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            telegram_id INTEGER  UNIQUE,
            username TEXT,
            first_name TEXT,
            last_name TEXT,
            is_banned INTEGER DEFAULT 0,
            is_bot_blocked INTEGER DEFAULT 0,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            used_trial INTEGER DEFAULT 0,
            referral_code TEXT,
            referred_by INTEGER REFERENCES users(id),
            personal_balance INTEGER DEFAULT 0,
            referral_coefficient REAL DEFAULT 1.0,
            active_promo_code_id INTEGER
        , last_key_number INTEGER NOT NULL DEFAULT 0 CHECK (last_key_number >= 0), merged_into_user_id INTEGER REFERENCES users(id), account_name TEXT);
CREATE TABLE "vpn_keys" (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id INTEGER NOT NULL,
            server_id INTEGER,
            tariff_id INTEGER NOT NULL,
            panel_email TEXT,
            custom_name TEXT,
            expires_at DATETIME,
            created_at DATETIME DEFAULT CURRENT_TIMESTAMP,
            traffic_used INTEGER DEFAULT 0,
            traffic_limit INTEGER DEFAULT 0,
            traffic_updated_at DATETIME,
            traffic_notified_pct INTEGER DEFAULT 100,
            sub_id TEXT,
            traffic_limit_override INTEGER
                CHECK (traffic_limit_override IS NULL OR traffic_limit_override >= 0),
            max_ips_override INTEGER
                CHECK (max_ips_override IS NULL OR max_ips_override BETWEEN 0 AND 999), inactive_since TEXT, inactive_event_token TEXT,
            CHECK (
                (server_id IS NULL AND panel_email IS NULL AND sub_id IS NULL)
                OR
                (server_id IS NOT NULL
                 AND panel_email IS NOT NULL
                 AND sub_id IS NOT NULL
                 AND LENGTH(TRIM(panel_email)) > 0
                 AND LENGTH(TRIM(sub_id)) > 0)
            ),
            FOREIGN KEY (user_id) REFERENCES users(id),
            FOREIGN KEY (server_id) REFERENCES servers(id),
            FOREIGN KEY (tariff_id) REFERENCES tariffs(id)
        );
CREATE INDEX idx_account_sessions_owner
            ON account_sessions(user_id, expires_at);
CREATE INDEX idx_auth_challenges_expiry ON auth_challenges(expires_at);
CREATE UNIQUE INDEX idx_auth_challenges_provider ON auth_challenges(method, provider_config_hash, provider_request_id);
CREATE UNIQUE INDEX idx_balance_operations_payment_referral ON balance_operations(user_id, operation_type, source, reference_type, reference_id) WHERE reference_type = 'payment_referral' AND reference_id IS NOT NULL;
CREATE UNIQUE INDEX idx_balance_operations_payment_topup
        ON balance_operations(reference_type, reference_id)
        WHERE reference_type = 'payment_topup' AND reference_id IS NOT NULL;
CREATE INDEX idx_balance_operations_reference ON balance_operations(reference_type, reference_id);
CREATE INDEX idx_balance_operations_user_created ON balance_operations(user_id, created_at);
CREATE INDEX idx_extension_completion_jobs_due
        ON extension_completion_jobs(state, next_retry_at, lease_until)
        ;
CREATE INDEX idx_extension_events_due
        ON extension_event_deliveries(state, next_attempt_at, lease_until, id);
CREATE INDEX idx_extension_events_handler
        ON extension_event_deliveries(extension_id, handler_name, state);
CREATE INDEX idx_extension_tasks_due
        ON extension_scheduled_tasks(state, next_attempt_at, lease_until, id);
CREATE INDEX idx_extension_tasks_handler
        ON extension_scheduled_tasks(extension_id, handler_name, state);
CREATE INDEX idx_key_lifecycle_event_emitted ON key_lifecycle_event_log(emitted_at);
CREATE INDEX idx_key_lifecycle_event_lookup ON key_lifecycle_event_log(event_name, vpn_key_id, event_token);
CREATE INDEX idx_key_operation_log_key_created ON key_operation_log(vpn_key_id, created_at);
CREATE INDEX idx_key_operation_log_user_created ON key_operation_log(user_id, created_at);
CREATE UNIQUE INDEX idx_key_operations_payment_reward ON key_operation_log(user_id, source, reference_type, reference_id) WHERE reference_type IN ('payment_referral', 'payment_promo_reward') AND reference_id IS NOT NULL;
CREATE INDEX idx_lapsed_coupon_deliveries_coupon
        ON lapsed_coupon_deliveries(coupon_id);
CREATE INDEX idx_lapsed_coupon_deliveries_due
        ON lapsed_coupon_deliveries(status, lapsed_at, id);
CREATE INDEX idx_module_receipt_cleanup ON account_operations(completed_at,id) WHERE kind GLOB 'module.*' AND completed_at IS NOT NULL;
CREATE INDEX idx_module_receipt_kind ON account_operations(kind) WHERE completed_at IS NOT NULL AND purged_at IS NULL;
CREATE UNIQUE INDEX idx_notification_log_unique ON notification_log(vpn_key_id, sent_at);
CREATE INDEX idx_notification_log_vpn_key ON notification_log(vpn_key_id);
CREATE INDEX idx_page_routes_page_key ON page_routes(page_key);
CREATE INDEX idx_pages_page_kind ON pages(page_kind);
CREATE UNIQUE INDEX idx_panel_identity_rename_open ON panel_identity_renames(key_id) WHERE state != 'done';
CREATE INDEX idx_payment_auto_checks_due
        ON payment_auto_checks(state, next_check_at);
CREATE INDEX idx_payment_provider_orders_external ON payment_provider_orders(provider_id, provider_payment_id);
CREATE INDEX idx_payment_provider_orders_provider ON payment_provider_orders(provider_id, status);
CREATE INDEX idx_payments_extension_history
        ON payments(user_id, id DESC);
CREATE INDEX idx_payments_fulfillment ON payments(fulfillment_status, provider_confirmed_at);
CREATE INDEX idx_payments_key_status_paid_at ON payments(vpn_key_id, status, paid_at DESC);
CREATE INDEX idx_payments_order_id ON payments(order_id);
CREATE INDEX idx_payments_origin_pending ON payments(fulfillment_status, origin_extension_id) WHERE origin_extension_id IS NOT NULL;
CREATE INDEX idx_payments_origin_workflow ON payments(origin_extension_id, origin_workflow_id) WHERE origin_extension_id IS NOT NULL;
CREATE INDEX idx_payments_paid_at ON payments(paid_at);
CREATE INDEX idx_payments_promo_code_id ON payments(promo_code_id);
CREATE INDEX idx_payments_status_paid_at ON payments(status, paid_at);
CREATE INDEX idx_payments_user_id ON payments(user_id);
CREATE INDEX idx_promo_codes_expires ON promo_codes(expires_at);
CREATE UNIQUE INDEX idx_promo_codes_lapsed_coupon
        ON promo_codes(source) WHERE source LIKE 'auto_lapsed:%';
CREATE UNIQUE INDEX idx_promo_codes_payment_coupon ON promo_codes(source) WHERE source LIKE 'auto_payment:%';
CREATE INDEX idx_promo_codes_source ON promo_codes(source);
CREATE INDEX idx_promo_codes_type ON promo_codes(type, is_active);
CREATE INDEX idx_promo_link_visits_code ON promo_link_visits(promo_code_id, created_at);
CREATE INDEX idx_promo_link_visits_user ON promo_link_visits(user_id, created_at);
CREATE INDEX idx_promo_redemptions_code_status ON promo_redemptions(promo_code_id, status);
CREATE UNIQUE INDEX idx_promo_redemptions_order ON promo_redemptions(order_id) WHERE status != 'canceled';
CREATE INDEX idx_promo_redemptions_user ON promo_redemptions(user_id, created_at);
CREATE INDEX idx_semantic_action_contexts_order
        ON semantic_action_contexts(order_id)
        WHERE order_id IS NOT NULL
        ;
CREATE INDEX idx_semantic_action_contexts_user_state
        ON semantic_action_contexts(user_id, state, expires_at)
        ;
CREATE INDEX idx_server_groups_group ON server_groups(group_id);
CREATE INDEX idx_subscription_bindings_component
        ON subscription_bindings(component_key_id, host_key_id)
        ;
CREATE INDEX idx_subscription_composition_sync_due
        ON subscription_composition_sync(state, next_attempt_at, lease_until)
        ;
CREATE UNIQUE INDEX idx_support_admin_notifications_generated ON support_admin_notifications(support_message_id, admin_telegram_id) WHERE support_message_id IS NOT NULL;
CREATE INDEX idx_support_admin_notifications_thread ON support_admin_notifications(thread_id, is_active);
CREATE UNIQUE INDEX idx_support_messages_extension_operation ON support_messages(origin_extension_id, origin_operation_key) WHERE origin_type = 'extension';
CREATE INDEX idx_support_messages_thread ON support_messages(thread_id, created_at);
CREATE INDEX idx_support_messages_thread_id ON support_messages(thread_id, id);
CREATE INDEX idx_support_threads_activity ON support_threads(last_message_at DESC, id DESC);
CREATE INDEX idx_support_threads_assigned ON support_threads(assigned_admin_id, updated_at);
CREATE INDEX idx_support_threads_status_activity ON support_threads(status, last_message_at DESC, id DESC);
CREATE INDEX idx_support_threads_user ON support_threads(user_telegram_id, created_at);
CREATE UNIQUE INDEX idx_tariffs_admin_custom_group ON tariffs(group_id) WHERE system_type = 'admin_custom';
CREATE UNIQUE INDEX idx_trial_activations_legacy_user ON trial_activations(user_id) WHERE legacy_global_block = 1;
CREATE INDEX idx_trial_activations_offer ON trial_activations(offer_id);
CREATE UNIQUE INDEX idx_trial_activations_user_group ON trial_activations(user_id, group_id) WHERE legacy_global_block = 0 AND group_id IS NOT NULL;
CREATE UNIQUE INDEX idx_trial_offers_primary ON trial_offers(is_primary) WHERE is_primary = 1;
CREATE UNIQUE INDEX idx_users_account_name ON users(account_name) WHERE account_name IS NOT NULL AND account_name <> '';
CREATE INDEX idx_users_created_at ON users(created_at);
CREATE INDEX idx_users_is_bot_blocked ON users(is_bot_blocked);
CREATE INDEX idx_users_referral_code ON users(referral_code);
CREATE INDEX idx_users_referred_by ON users(referred_by);
CREATE INDEX idx_users_telegram_id ON users(telegram_id);
CREATE INDEX idx_users_username_lower ON users(LOWER(username));
CREATE INDEX idx_vpn_keys_expires_at ON vpn_keys(expires_at);
CREATE INDEX idx_vpn_keys_panel_email_lower ON vpn_keys(LOWER(panel_email));
CREATE INDEX idx_vpn_keys_server_email ON vpn_keys(server_id, panel_email);
CREATE INDEX idx_vpn_keys_server_id ON vpn_keys(server_id);
CREATE INDEX idx_vpn_keys_user_expires ON vpn_keys(user_id, expires_at DESC);
CREATE INDEX idx_vpn_keys_user_id ON vpn_keys(user_id);
CREATE TRIGGER servers_subscription_capability_after_update
        AFTER UPDATE OF is_active, panel_version ON servers
        WHEN OLD.is_active IS NOT NEW.is_active
          OR OLD.panel_version IS NOT NEW.panel_version
        BEGIN
            UPDATE subscription_composition_sync
            SET state = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN state
                    ELSE 'pending'
                END,
                desired_revision = desired_revision + 1,
                attempts = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN attempts
                    ELSE 0
                END,
                next_attempt_at = NULL,
                lease_until = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_until
                    ELSE NULL
                END,
                lease_owner_token = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_owner_token
                    ELSE NULL
                END,
                last_error_code = NULL,
                updated_at = CURRENT_TIMESTAMP
            WHERE host_key_id IN (
                SELECT id FROM vpn_keys WHERE server_id = NEW.id
            );
        END;
CREATE TRIGGER subscription_bindings_after_delete
        AFTER DELETE ON subscription_bindings
        WHEN EXISTS (SELECT 1 FROM vpn_keys WHERE id = OLD.host_key_id)
        BEGIN
            INSERT INTO subscription_composition_sync (
                host_key_id, state, desired_revision, applied_revision,
                applied_tokens_json, attempts, next_attempt_at, lease_until,
                last_error_code, updated_at
            ) VALUES (
                OLD.host_key_id, 'pending', 1, 0, '[]', 0, NULL, NULL,
                NULL, CURRENT_TIMESTAMP
            )
            ON CONFLICT(host_key_id) DO UPDATE SET
                state = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN state
                    ELSE 'pending'
                END,
                desired_revision = desired_revision + 1,
                attempts = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN attempts
                    ELSE 0
                END,
                next_attempt_at = NULL,
                lease_until = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_until
                    ELSE NULL
                END,
                lease_owner_token = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_owner_token
                    ELSE NULL
                END,
                last_error_code = NULL,
                updated_at = CURRENT_TIMESTAMP;
        END;
CREATE TRIGGER subscription_bindings_after_insert
        AFTER INSERT ON subscription_bindings
        BEGIN
            INSERT INTO subscription_composition_sync (
                host_key_id, state, desired_revision, applied_revision,
                applied_tokens_json, attempts, next_attempt_at, lease_until,
                last_error_code, updated_at
            ) VALUES (
                NEW.host_key_id, 'pending', 1, 0, '[]', 0, NULL, NULL,
                NULL, CURRENT_TIMESTAMP
            )
            ON CONFLICT(host_key_id) DO UPDATE SET
                state = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN state
                    ELSE 'pending'
                END,
                desired_revision = desired_revision + 1,
                attempts = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN attempts
                    ELSE 0
                END,
                next_attempt_at = NULL,
                lease_until = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_until
                    ELSE NULL
                END,
                lease_owner_token = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_owner_token
                    ELSE NULL
                END,
                last_error_code = NULL,
                updated_at = CURRENT_TIMESTAMP;
        END;
CREATE TRIGGER trg_key_inactivity_insert
        AFTER INSERT ON vpn_keys WHEN ((COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) OR (COALESCE(NEW.traffic_limit, 0) > 0 AND COALESCE(NEW.traffic_used, 0) >= NEW.traffic_limit))
        BEGIN
            UPDATE vpn_keys SET inactive_since = CASE WHEN (COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) THEN NEW.expires_at ELSE CURRENT_TIMESTAMP END,
                inactive_event_token = CASE WHEN (COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) AND NOT EXISTS (SELECT 1 FROM key_lifecycle_event_log ev WHERE ev.vpn_key_id = NEW.id AND ev.event_name = 'key_expired' AND ev.event_token = NEW.expires_at) THEN NEW.expires_at ELSE 'inactive:' || lower(hex(randomblob(16))) END
            WHERE id = NEW.id;
        END;
CREATE TRIGGER trg_key_inactivity_update
        AFTER UPDATE OF expires_at, traffic_used, traffic_limit ON vpn_keys
        WHEN (NEW.expires_at IS NOT OLD.expires_at
            OR NEW.traffic_used IS NOT OLD.traffic_used
            OR NEW.traffic_limit IS NOT OLD.traffic_limit)
          AND ((((COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) OR (COALESCE(NEW.traffic_limit, 0) > 0 AND COALESCE(NEW.traffic_used, 0) >= NEW.traffic_limit)) AND OLD.inactive_since IS NULL)
            OR (NOT ((COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) OR (COALESCE(NEW.traffic_limit, 0) > 0 AND COALESCE(NEW.traffic_used, 0) >= NEW.traffic_limit)) AND OLD.inactive_since IS NOT NULL))
        BEGIN
            UPDATE vpn_keys SET inactive_since = CASE
                WHEN NOT ((COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) OR (COALESCE(NEW.traffic_limit, 0) > 0 AND COALESCE(NEW.traffic_used, 0) >= NEW.traffic_limit)) THEN NULL
                WHEN ((COALESCE(TRIM(CAST(OLD.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(OLD.expires_at) <= datetime('now'), 0)) OR (COALESCE(OLD.traffic_limit, 0) > 0 AND COALESCE(OLD.traffic_used, 0) >= OLD.traffic_limit))
                    THEN COALESCE(COALESCE(OLD.inactive_since, CASE WHEN (COALESCE(TRIM(CAST(OLD.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(OLD.expires_at) <= datetime('now'), 0)) THEN OLD.expires_at END), CASE WHEN (COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) THEN NEW.expires_at ELSE CURRENT_TIMESTAMP END)
                ELSE CASE WHEN (COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) THEN NEW.expires_at ELSE CURRENT_TIMESTAMP END END,
                inactive_event_token = CASE
                WHEN NOT ((COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) OR (COALESCE(NEW.traffic_limit, 0) > 0 AND COALESCE(NEW.traffic_used, 0) >= NEW.traffic_limit)) THEN NULL
                WHEN ((COALESCE(TRIM(CAST(OLD.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(OLD.expires_at) <= datetime('now'), 0)) OR (COALESCE(OLD.traffic_limit, 0) > 0 AND COALESCE(OLD.traffic_used, 0) >= OLD.traffic_limit))
                    THEN COALESCE(COALESCE(OLD.inactive_event_token, CASE WHEN (COALESCE(TRIM(CAST(OLD.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(OLD.expires_at) <= datetime('now'), 0)) THEN OLD.expires_at END), CASE WHEN (COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) AND NOT EXISTS (SELECT 1 FROM key_lifecycle_event_log ev WHERE ev.vpn_key_id = NEW.id AND ev.event_name = 'key_expired' AND ev.event_token = NEW.expires_at) THEN NEW.expires_at ELSE 'inactive:' || lower(hex(randomblob(16))) END)
                ELSE CASE WHEN (COALESCE(TRIM(CAST(NEW.expires_at AS TEXT)) GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*', 0) AND COALESCE(datetime(NEW.expires_at) <= datetime('now'), 0)) AND NOT EXISTS (SELECT 1 FROM key_lifecycle_event_log ev WHERE ev.vpn_key_id = NEW.id AND ev.event_name = 'key_expired' AND ev.event_token = NEW.expires_at) THEN NEW.expires_at ELSE 'inactive:' || lower(hex(randomblob(16))) END END
            WHERE id = NEW.id;
        END;
CREATE TRIGGER trg_payments_prevent_v1_downgrade
        BEFORE UPDATE OF intent_version ON payments
        WHEN OLD.intent_version = 1 AND NEW.intent_version <> 1
        BEGIN
            SELECT RAISE(ABORT, 'Payment Intent v1 cannot be downgraded');
        END;
CREATE TRIGGER trg_payments_require_v1_insert
        BEFORE INSERT ON payments
        WHEN NEW.intent_version <> 1
        BEGIN
            SELECT RAISE(ABORT, 'new payments require Payment Intent v1');
        END;
CREATE TRIGGER trg_trial_offers_protect_primary_delete
        BEFORE DELETE ON trial_offers
        WHEN OLD.is_primary = 1
        BEGIN
            SELECT RAISE(ABORT, 'primary trial offer cannot be deleted');
        END;
CREATE TRIGGER trg_trial_offers_protect_primary_marker
        BEFORE UPDATE OF is_primary ON trial_offers
        WHEN NEW.is_primary <> OLD.is_primary
        BEGIN
            SELECT RAISE(ABORT, 'trial offer primary marker is immutable');
        END;
CREATE TRIGGER trg_trial_offers_reject_missing_insert
        BEFORE INSERT ON trial_offers
        WHEN NEW.tariff_id IS NOT NULL
         AND NOT EXISTS (
                SELECT 1 FROM tariffs WHERE id = NEW.tariff_id
             )
        BEGIN
            SELECT RAISE(ABORT, 'trial tariff does not exist');
        END;
CREATE TRIGGER trg_trial_offers_reject_missing_update
        BEFORE UPDATE OF tariff_id ON trial_offers
        WHEN NEW.tariff_id IS NOT NULL
         AND NOT EXISTS (
                SELECT 1 FROM tariffs WHERE id = NEW.tariff_id
             )
        BEGIN
            SELECT RAISE(ABORT, 'trial tariff does not exist');
        END;
CREATE TRIGGER trg_trial_offers_reject_system_insert
        BEFORE INSERT ON trial_offers
        WHEN NEW.tariff_id IS NOT NULL
         AND EXISTS (
                SELECT 1 FROM tariffs
                WHERE id = NEW.tariff_id AND system_type IS NOT NULL
             )
        BEGIN
            SELECT RAISE(ABORT, 'system tariff cannot be used by a trial offer');
        END;
CREATE TRIGGER trg_trial_offers_reject_system_update
        BEFORE UPDATE OF tariff_id ON trial_offers
        WHEN NEW.tariff_id IS NOT NULL
         AND EXISTS (
                SELECT 1 FROM tariffs
                WHERE id = NEW.tariff_id AND system_type IS NOT NULL
             )
        BEGIN
            SELECT RAISE(ABORT, 'system tariff cannot be used by a trial offer');
        END;
CREATE TRIGGER trg_trial_offers_touch_updated_at
        AFTER UPDATE OF tariff_id, is_enabled ON trial_offers
        BEGIN
            UPDATE trial_offers
            SET updated_at = CURRENT_TIMESTAMP
            WHERE id = NEW.id;
        END;
CREATE TRIGGER trg_trial_usage_scope_insert
        BEFORE INSERT ON settings
        WHEN NEW.key = 'trial_usage_scope'
         AND NEW.value NOT IN ('once_per_user', 'once_per_group')
        BEGIN
            SELECT RAISE(ABORT, 'invalid trial usage scope');
        END;
CREATE TRIGGER trg_trial_usage_scope_update
        BEFORE UPDATE OF value ON settings
        WHEN NEW.key = 'trial_usage_scope'
         AND NEW.value NOT IN ('once_per_user', 'once_per_group')
        BEGIN
            SELECT RAISE(ABORT, 'invalid trial usage scope');
        END;
CREATE TRIGGER vpn_keys_subscription_identity_after_update
        AFTER UPDATE OF server_id, panel_email, sub_id ON vpn_keys
        WHEN OLD.server_id IS NOT NEW.server_id
          OR OLD.panel_email IS NOT NEW.panel_email
          OR OLD.sub_id IS NOT NEW.sub_id
        BEGIN
            INSERT INTO subscription_composition_sync (
                host_key_id, state, desired_revision, applied_revision,
                applied_tokens_json, attempts, next_attempt_at, lease_until,
                last_error_code, updated_at
            )
            SELECT NEW.id, 'pending', 1, 0, '[]', 0, NULL, NULL,
                   NULL, CURRENT_TIMESTAMP
            WHERE EXISTS (
                SELECT 1 FROM subscription_bindings
                WHERE host_key_id = NEW.id
            )
            ON CONFLICT(host_key_id) DO UPDATE SET
                state = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN state
                    ELSE 'pending'
                END,
                desired_revision = desired_revision + 1,
                attempts = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN attempts
                    ELSE 0
                END,
                next_attempt_at = NULL,
                lease_until = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_until
                    ELSE NULL
                END,
                lease_owner_token = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_owner_token
                    ELSE NULL
                END,
                last_error_code = NULL,
                updated_at = CURRENT_TIMESTAMP;

            INSERT INTO subscription_composition_sync (
                host_key_id, state, desired_revision, applied_revision,
                applied_tokens_json, attempts, next_attempt_at, lease_until,
                last_error_code, updated_at
            )
            SELECT DISTINCT b.host_key_id, 'pending', 1, 0, '[]', 0,
                   NULL, NULL, NULL, CURRENT_TIMESTAMP
            FROM subscription_bindings AS b
            WHERE b.component_key_id = NEW.id
            ON CONFLICT(host_key_id) DO UPDATE SET
                state = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN state
                    ELSE 'pending'
                END,
                desired_revision = desired_revision + 1,
                attempts = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN attempts
                    ELSE 0
                END,
                next_attempt_at = NULL,
                lease_until = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_until
                    ELSE NULL
                END,
                lease_owner_token = CASE
                    WHEN lease_until > CURRENT_TIMESTAMP THEN lease_owner_token
                    ELSE NULL
                END,
                last_error_code = NULL,
                updated_at = CURRENT_TIMESTAMP;
        END;
DELETE FROM "sqlite_sequence";
INSERT INTO "sqlite_sequence" VALUES('payment_provider_orders',0);
INSERT INTO "sqlite_sequence" VALUES('payments',0);
INSERT INTO "sqlite_sequence" VALUES('referral_levels',3);
INSERT INTO "sqlite_sequence" VALUES('servers',0);
INSERT INTO "sqlite_sequence" VALUES('support_messages',0);
INSERT INTO "sqlite_sequence" VALUES('support_threads',0);
INSERT INTO "sqlite_sequence" VALUES('tariff_groups',1);
INSERT INTO "sqlite_sequence" VALUES('tariffs',1);
INSERT INTO "sqlite_sequence" VALUES('trial_offers',1);
INSERT INTO "sqlite_sequence" VALUES('users',0);
INSERT INTO "sqlite_sequence" VALUES('vpn_keys',0);
