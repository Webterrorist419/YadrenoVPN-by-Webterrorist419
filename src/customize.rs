//! Admin-only customization reset. Keep an independent SQLite backup and the
//! active signed-publication pointer before changing any visible state.
use crate::*;
use std::fs;
use telegram::{btn, page, remember};

fn apply(c: &mut Connection, app: &App) -> Result<String> {
    let dir = format!("data/custom-reset-{}-{}", now(), token(6));
    let root = Path::new(&dir);
    backup::private_dir(root)?;
    let snapshot = root.join("vpn_bot.db");
    c.backup("main", &snapshot, None)?;
    let saved = Connection::open_with_flags(&snapshot, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    ensure!(
        saved.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
        "backup"
    );
    let clean = root.join("base.db");
    db::open(Path::new(":memory:"), &app.lang)?.backup("main", &clean, None)?;
    let current = Path::new("web_runtime/active.json");
    let pointer = root.join("active.json");
    if current.try_exists()? {
        ensure!(current.symlink_metadata()?.is_file(), "bad UI pointer");
        fs::copy(current, &pointer)?;
    }
    let mut slot = app
        .ui
        .as_ref()
        .map(|ui| ui.write().map_err(|_| Fault("internal_error")))
        .transpose()?;
    c.execute(
        "ATTACH DATABASE ? AS fresh",
        [clean.to_str().context("path")?],
    )?;
    let result = (|| -> Result<Option<ui::Ui>> {
        let tx = c.transaction()?;
        tx.execute_batch("DELETE FROM page_routes;
            DELETE FROM pages WHERE page_kind IN ('core','custom','legacy_custom');
            INSERT INTO pages(page_key,text_default,image_default,media_type_default,buttons_default,guard_names,hook_names,page_kind)
                SELECT page_key,text_default,image_default,media_type_default,buttons_default,guard_names,hook_names,page_kind FROM fresh.pages WHERE page_kind='core';
            INSERT INTO page_routes(route_key,page_key,guard_names,hook_names,is_enabled) SELECT route_key,page_key,guard_names,hook_names,is_enabled FROM fresh.page_routes;
            UPDATE user_ui_texts SET text_custom=NULL;
            DELETE FROM settings WHERE key IN('telegram_reply_keyboard','broadcast_message') OR key GLOB 'rust_module_*';
            UPDATE settings SET value='0' WHERE key IN('custom_extensions_enabled','custom_payment_webhooks_enabled','yadreno_admin_core_changes_enabled','broadcast_in_progress','broadcast_stop_requested');
            UPDATE settings SET value=CAST(value AS INTEGER)+1 WHERE key='broadcast_config_revision';
            UPDATE settings SET value=(SELECT value FROM fresh.settings f WHERE f.key=settings.key) WHERE key IN('web_ui_preset','web_ui_theme','broadcast_style_profile','my_keys_item_template','notification_text','traffic_notification_text','referral_new_ref_notification_text','referral_purchase_notification_text') AND key IN(SELECT key FROM fresh.settings);
            DELETE FROM extension_storage;
            DELETE FROM extension_schema_versions;")?;
        for table in ["extension_event_deliveries", "extension_scheduled_tasks"] {
            tx.execute(&format!("UPDATE {table} SET state='degraded',last_error_code='customization_reset',completed_at=CURRENT_TIMESTAMP,lease_until=NULL,claim_token=NULL WHERE state IN ('pending','processing')"),[])?;
        }
        let replacement = if pointer.exists() {
            fs::remove_file(current)?;
            if slot.is_some() {
                Some(ui::Ui::load(Path::new("web_runtime"), &app.lang)?)
            } else {
                None
            }
        } else {
            None
        };
        tx.commit()?;
        Ok(replacement)
    })();
    let _ = c.execute_batch("DETACH DATABASE fresh");
    if result.is_err() && pointer.exists() && !current.exists() {
        fs::copy(&pointer, current)?;
    }
    if let Some(ui) = result?
        && let Some(cache) = slot.as_mut()
    {
        **cache = Arc::new(ui);
    }
    fs::remove_file(clean)?;
    Ok(dir)
}

pub async fn handle(
    app: &App,
    chat: i64,
    args: &[&str],
    msg: &Value,
    prev: &Value,
) -> Result<Value> {
    let back = vec![btn("Отмена", "admin_panel")];
    let phrase = s(&app.admin["customization_reset.module.1"]);
    match args.get(1).copied() {
        None => {
            let stats=db::run(&app.db,|c|one(c,"SELECT (SELECT count(*) FROM pages WHERE text_custom IS NOT NULL OR buttons_custom IS NOT NULL OR image_custom IS NOT NULL OR page_kind IN ('custom','legacy_custom')) AS pages,(SELECT count(*) FROM extension_storage) AS records",[])).await?;
            let proof = token(12);
            remember(app, chat, json!({"confirm_reset":proof})).await;
            Ok(page(
                &format!(
                    "🧹 <b>Сброс оформления</b>\nИзменённых страниц — {}\nЗаписей расширений — {}\n\nБудут восстановлены исходные тексты, меню, маршруты и дизайн сайта, очищено хранилище расширений и остановлены их задания. Перед сбросом будет создана резервная копия. Аккаунты, подписки, оплаты и настройки подключения сохранятся.",
                    stats["pages"], stats["records"]
                ),
                vec![
                    vec![btn("Продолжить", &format!("admin_reset:verify:{proof}"))],
                    back,
                ],
            ))
        }
        Some("verify") => {
            require(
                !phrase.is_empty() && args.get(2).is_some_and(|x| *x == prev["confirm_reset"]),
                "access_denied",
            )?;
            remember(
                app,
                chat,
                json!({"next":"admin_reset:apply","proof":prev["confirm_reset"]}),
            )
            .await;
            Ok(page(
                &format!("Для подтверждения отправьте <code>{}</code>", html(phrase)),
                vec![back],
            ))
        }
        Some("apply")
            if prev["next"] == "admin_reset:apply"
                && prev["proof"].is_string()
                && !phrase.is_empty()
                && msg["text"] == phrase =>
        {
            let state = app.clone();
            let saved = db::run(&app.db, move |c| apply(c, &state)).await?;
            app.dialogs.lock().await.clear();
            Ok(page(
                &format!(
                    "✅ Оформление восстановлено.\nРезервная копия в <code>{}</code>",
                    html(&saved)
                ),
                vec![vec![telegram::home(app)]],
            ))
        }
        _ => Ok(page("Сброс отменён.", vec![vec![telegram::home(app)]])),
    }
}
