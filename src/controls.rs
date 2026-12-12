//! Settings edited by administrators via Telegram. Use a fixed catalog: user-supplied
//! callback data must never become an arbitrary database field or setting name.
use crate::*;
use telegram::{btn, page, remember};
const BAD: &str = "invalid_request";
const FIELDS: &[(&str, &str, &str)] = &[
    ("device_limit_mode", "Ограничение устройств", "ip|hwid"),
    (
        "notification_days",
        "Предупреждение об истечении, дней",
        "0..365",
    ),
    (
        "expired_key_panel_cleanup_delay_days",
        "Удалять из панели через дней",
        "0..3650",
    ),
    (
        "expired_key_retention_days",
        "Хранить истёкшие подписки, дней",
        "1..3650",
    ),
    ("account_cleanup_enabled", "Автоудаление аккаунтов", "0|1"),
    (
        "account_cleanup_days",
        "Срок неактивности аккаунта, дней",
        "1..3650",
    ),
    (
        "account_cleanup_interval",
        "Интервал очистки, дней",
        "1..3650",
    ),
    ("daily_tasks_time", "Время ежедневных задач", "HH:MM"),
    ("key_name_prefix", "Начало названия подписки", "text"),
    ("my_keys_item_template", "Шаблон списка подписок", "text"),
    (
        "telegram_reply_keyboard",
        "Нижние кнопки Telegram",
        "keyboard",
    ),
    ("notification_text", "Текст напоминания", "text"),
    (
        "traffic_notification_text",
        "Предупреждение о трафике",
        "text",
    ),
    (
        "support_claim_cleanup_mode",
        "Когда администратор отвечает",
        "remove_button|delete_message",
    ),
    (
        "coupon_auto_discount_percent",
        "Скидка за покупку, %",
        "1..100",
    ),
    (
        "coupon_auto_lifetime_days",
        "Срок купона за покупку, дней",
        "1..3650",
    ),
    (
        "coupon_lapsed_discount_percent",
        "Скидка для возврата, %",
        "1..100",
    ),
    (
        "coupon_lapsed_delay_days",
        "Когда отправить купон, дней",
        "0..3650",
    ),
    (
        "coupon_lapsed_lifetime_days",
        "Срок купона для возврата, дней",
        "1..3650",
    ),
    ("web_ui_preset", "Оформление сайта", "clear|signal|friendly"),
    ("web_ui_theme", "Начальная тема", "light|dark"),
    (
        "web_ui_sync_interval_seconds",
        "Проверка обновлений сайта, секунд",
        "30..86400",
    ),
    ("cards_yookassa_receipt", "Чеки ЮKassa для Telegram", "0|1"),
    (
        "referral_attribution_window_hours",
        "Срок привязки реферала, часов",
        "1..8760",
    ),
    (
        "referral_new_ref_notifications_enabled",
        "Оповещение о реферале",
        "0|1",
    ),
    (
        "referral_purchase_notifications_enabled",
        "Оповещение о покупке реферала",
        "0|1",
    ),
    (
        "referral_new_ref_notification_text",
        "Текст о новом реферале",
        "text",
    ),
    (
        "referral_purchase_notification_text",
        "Текст о покупке реферала",
        "text",
    ),
    (
        "telegram_link_domain",
        "Домен ссылок Telegram",
        "t.me|telegram.me",
    ),
];

fn validate(rule: &str, raw: &str) -> Result<String> {
    require(!raw.is_empty() && raw.chars().count() <= 3500, BAD)?;
    match rule {
        "HH:MM" => {
            chrono::NaiveTime::parse_from_str(raw, "%H:%M")?;
        }
        "text" => {}
        "keyboard" => {
            if raw == "-" {
                return Ok(String::new());
            }
            keyboard(raw)?;
        }
        _ if rule.contains('|') => require(rule.split('|').any(|v| v == raw), BAD)?,
        _ => {
            let (low, high) = rule.split_once("..").ok_or(Fault(BAD))?;
            let n = raw.parse::<i64>()?;
            require(
                (low.parse::<i64>()?..=high.parse::<i64>()?).contains(&n),
                BAD,
            )?;
            return Ok(n.to_string());
        }
    }
    Ok(raw.to_owned())
}
pub fn keyboard(raw: &str) -> Result<Value> {
    let parsed: Value = serde_json::from_str(raw)?;
    let rows = parsed["rows"].as_array().ok_or(Fault(BAD))?;
    let text = s(&parsed["message_text"]);
    require(
        !rows.is_empty()
            && rows.len() <= 100
            && !text.trim().is_empty()
            && text.chars().count() <= 4096,
        BAD,
    )?;
    let mut keys = vec![];
    let mut labels = json!({});
    for row in rows {
        let mut line = vec![];
        for item in row.as_array().ok_or(Fault(BAD))? {
            let label = s(&item["label"]).trim();
            let command = match s(&item["command"]) {
                "/start" => "cmd_back_main",
                "/help" => "cmd_help",
                "/id" => "cmd_show_id",
                "/mykeys" | "/my_keys" => "cmd_my_keys",
                "/buy" => "cmd_buy",
                "/support" => "cmd_support",
                _ => continue,
            };
            require(
                !label.is_empty()
                    && !label.contains(['\n', '\r'])
                    && label.chars().count() <= 64
                    && labels.get(label).is_none(),
                BAD,
            )?;
            labels[label] = json!(command);
            line.push(json!({"text":label}));
        }
        if !line.is_empty() {
            keys.push(line)
        }
    }
    require(!keys.is_empty(), BAD)?;
    Ok(
        json!({"labels":labels,"message":{"text":text,"reply_markup":{"keyboard":keys,"resize_keyboard":true}}}),
    )
}

async fn version(app: &App, server: &Value) -> Result<String> {
    let panel = panel::Panel::connect(app, server.clone()).await?;
    for path in [
        "/panel/api/server/status",
        "/panel/api/server/getPanelUpdateInfo",
    ] {
        let v = panel.call("GET", path, Value::Null).await?;
        for key in ["currentVersion", "panelVersion", "version"] {
            let raw = s(&v[key]);
            if api::version(raw)[0] > 0 && raw.len() < 32 {
                return Ok(raw.to_owned());
            }
        }
    }
    bail!(Fault("panel_unavailable"))
}

async fn devices(app: &App, mode: &str) -> Result<Vec<String>> {
    let all = db::run(&app.db, |c| {
        rows(c, "SELECT * FROM servers WHERE is_active=1 ORDER BY id", [])
    })
    .await?;
    let mut problems = vec![];
    let mut versions = vec![];
    if mode == "hwid" {
        for srv in &all {
            let v = version(app, srv).await.unwrap_or_default();
            if api::version(&v) < [3, 7, 0] {
                problems.push(format!(
                    "{} · {}",
                    html(s(&srv["name"])),
                    if v.is_empty() {
                        "нет ответа".to_string()
                    } else {
                        html(&v)
                    }
                ));
            } else {
                versions.push((n(&srv["id"]), v))
            }
        }
    }
    if problems.is_empty() {
        let mode = mode.to_owned();
        db::run(&app.db,move|c|{
            let tx=c.transaction()?;
            require(rows(&tx,"SELECT * FROM servers WHERE is_active=1 ORDER BY id",[])?==all,"conflict")?;
            for (id,v) in versions{tx.execute("UPDATE servers SET panel_version=? WHERE id=?",params![v,id])?;}
            if setting(&tx,"device_limit_mode")?!=mode{
                set(&tx,"device_limit_mode",&mode)?;
                tx.execute("INSERT INTO rust_key_sync(key_id,access_dirty) SELECT k.id,1 FROM vpn_keys k WHERE k.server_id IS NOT NULL AND k.sub_id<>'' AND (k.expires_at IS NULL OR datetime(k.expires_at)>CURRENT_TIMESTAMP) ON CONFLICT(key_id) DO UPDATE SET access_dirty=1",[])?;
            }
            tx.commit()?;Ok(())
        }).await?;
    }
    Ok(problems)
}

pub async fn handle(
    app: &App,
    chat: i64,
    args: &[&str],
    msg: &Value,
    prev: &Value,
) -> Result<Value> {
    let op = args.get(1).copied().unwrap_or("list");
    let index = args
        .get(2)
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or_default();
    let mut back = "admin_bot_settings".to_string();
    let mut kb = vec![];
    let mut title = "⚙️ Настройки".to_string();
    if op == "check" || op == "sync" {
        let id = i64::try_from(index)?;
        let srv = panel::server(app, id).await?;
        let info = version(app, &srv).await?;
        let panel = panel::Panel::connect(app, srv.clone()).await?;
        let inbounds = panel.inbounds().await?;
        let enabled = panel::targets(&srv, &inbounds)?.len();
        title = format!(
            "✅ {} · 3x-ui {}\nИнбаунды — {enabled} из {}",
            html(s(&srv["name"])),
            html(&info),
            inbounds.len()
        );
        back = format!("admin_server:{id}");
        if op == "sync" {
            traffic::scan(app, srv).await?;
            title.push_str("\nИспользование трафика обновлено");
        } else {
            kb.push(vec![btn(
                "Обновить трафик",
                &format!("admin_cfg:sync:{id}"),
            )]);
        }
    } else if op == "list" {
        let items = db::run(&app.db, |c| {
            let mut list = vec![];
            for (i, (key, label, rule)) in FIELDS.iter().enumerate() {
                let v = setting(c, key)?;
                let shown = if v.is_empty() {
                    "—".to_string()
                } else if matches!(*rule, "keyboard" | "text") {
                    "✓".to_string()
                } else {
                    v
                };
                list.push(vec![btn(
                    &format!("{label} · {shown}"),
                    &format!("admin_cfg:open:{i}"),
                )]);
            }
            Ok(list)
        })
        .await?;
        kb.extend(items);
    } else {
        let &(key, label, rule) = FIELDS.get(index).ok_or(Fault(BAD))?;
        back = "admin_cfg:list".into();
        title = format!("<b>{}</b>", html(label));
        let current = db::run(&app.db, move |c| setting(c, key)).await?;
        if op == "open" {
            title.push_str(&format!(
                "\n<code>{}</code>",
                html(&current.chars().take(1000).collect::<String>())
            ));
            if rule.contains('|') {
                kb.push(
                    rule.split('|')
                        .map(|x| {
                            let name = match x {
                                "0" => "Выкл.",
                                "1" => "Вкл.",
                                "ip" => "IP",
                                "hwid" => "Устройства",
                                "light" => "Светлая",
                                "dark" => "Тёмная",
                                _ => x,
                            };
                            btn(name, &format!("admin_cfg:set:{index}:{x}"))
                        })
                        .collect(),
                );
            } else {
                let hint = match rule {
                    "keyboard" => {
                        "Отправьте JSON клавиатуры или «-» для отключения.\n<code>{\"message_text\":\"Меню\",\"rows\":[[{\"label\":\"Подписки\",\"command\":\"/mykeys\"}]]}</code>"
                    }
                    "text" => "Отправьте новый текст.",
                    _ => rule,
                };
                title.push_str(&format!("\n{hint}"));
                remember(
                    app,
                    chat,
                    json!({"next":format!("admin_cfg:save:{index}"),"before":current}),
                )
                .await;
            }
        } else {
            let raw = if op == "save" {
                require(
                    prev["next"] == format!("admin_cfg:save:{index}") && prev["before"] == current,
                    "conflict",
                )?;
                s(&msg["text"]).trim()
            } else {
                require(op == "set" && rule.contains('|'), BAD)?;
                args.get(3).copied().ok_or(Fault(BAD))?
            };
            let value = validate(rule, raw)?;
            if key == "device_limit_mode" {
                let failures = devices(app, &value).await?;
                if !failures.is_empty() {
                    return Ok(page(
                        &format!(
                            "Не удалось включить HWID. Нужна доступная 3x-ui версии 3.7.0 или новее.\n{}",
                            failures.join("\n")
                        ),
                        vec![vec![btn("⬅️", &back)]],
                    ));
                }
            } else {
                db::run(&app.db, move |c| {
                    require(setting(c, key)? == current, "conflict")?;
                    set(c, key, &value)
                })
                .await?;
            }
            title.push_str("\n✅");
        }
    }
    kb.push(vec![btn("⬅️", &back), telegram::home(app)]);
    Ok(page(&title, kb))
}

#[test]
fn keyboard_controls() {
    assert!(validate("0..25", "26").is_err());
    assert!(validate("HH:MM", "30:01").is_err());
    let raw = json!({"message_text":"Меню","rows":[[{"label":"A","command":"/my_keys"},{"label":"B","command":"/admin"}]]});
    let config = keyboard(&raw.to_string()).unwrap();
    assert_eq!(config["labels"]["A"], "cmd_my_keys");
    assert!(config["labels"]["B"].is_null());
}
