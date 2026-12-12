use crate::*;
use rust_decimal::Decimal;
use telegram::{btn, page, remember};
const INVALID: &str = "invalid_request";
fn label(id: &str) -> &str {
    match id {
        "crypto" => "Ya.Seller · USDT",
        "stars" => "Telegram Stars",
        "cards" => "Telegram Payments",
        "yookassa_qr" => "ЮKassa",
        "cryptobot" => "CryptoBot",
        "wata" => "WATA",
        "platega" => "Platega",
        "stripe" => "Stripe",
        "paypal" => "PayPal",
        "cardlink" => "Cardlink",
        "paytabs" => "PayTabs",
        "myfatoorah" => "MyFatoorah",
        "nowpayments" => "NOWPayments",
        "demo" => "Демооплата",
        _ => id,
    }
}
fn field_name(field: &str) -> &str {
    if field.ends_with("_region") {
        "Регион"
    } else if field.ends_with("_currency") {
        "Валюта"
    } else if field.ends_with("_token") {
        "Токен"
    } else if field.ends_with("_shop_id") {
        "ID магазина"
    } else if field.ends_with("_email") {
        "Электронная почта"
    } else if field.ends_with("_password") {
        "Пароль"
    } else if field.ends_with("_merchant_id") {
        "ID продавца"
    } else if field.ends_with("_client_id") {
        "ID клиента"
    } else if field.ends_with("_profile_id") {
        "ID профиля"
    } else if field == "paypal_environment" {
        "Среда PayPal"
    } else if field == "crypto_item_url" {
        "Ссылка на товар"
    } else {
        "Секретный ключ"
    }
}
fn flag(id: &str) -> String {
    if id == "demo" {
        "demo_payment_enabled".to_owned()
    } else {
        format!("{id}_enabled")
    }
}
fn valid_currency(code: &str) -> bool {
    (3..=4).contains(&code.len()) && code.bytes().all(|c| c.is_ascii_uppercase())
}
fn value(field: &str, raw: &str) -> Result<String> {
    let raw = raw.trim();
    require(
        !raw.is_empty() && raw.len() <= 4096 && !raw.contains(char::is_control),
        INVALID,
    )?;
    if raw == "-" {
        return Ok(String::new());
    }
    if field.ends_with("_currency") {
        let code = raw.to_ascii_uppercase();
        require(valid_currency(&code), INVALID)?;
        return Ok(code);
    }
    match field {
        "paypal_environment" => require(matches!(raw, "sandbox" | "live"), INVALID)?,
        "paytabs_region" => require(
            matches!(
                raw,
                "AE" | "SA" | "EG" | "OM" | "JO" | "KW" | "IQ" | "MA" | "QA" | "GLOBAL"
            ),
            INVALID,
        )?,
        "myfatoorah_region" => require(
            matches!(
                raw,
                "KW" | "BH" | "JO" | "OM" | "AE" | "SA" | "QA" | "EG" | "TEST"
            ),
            INVALID,
        )?,
        "crypto_item_url" => require(
            url::Url::parse(raw).is_ok_and(|u| {
                u.query_pairs()
                    .any(|(k, v)| k == "start" && v.starts_with("item-"))
            }),
            INVALID,
        )?,
        _ => {}
    }
    Ok(raw.to_owned())
}
fn mark(active: bool) -> &'static str {
    if active { "✅" } else { "⬜" }
}
fn rate(c: &Connection, txt: &str) -> Result<()> {
    let parts = txt.split_whitespace().collect::<Vec<_>>();
    require(parts.len() == 2, INVALID)?;
    let code = parts[0].to_ascii_uppercase();
    let base = setting(c, "base_currency")?;
    require(valid_currency(&code) && code != base, INVALID)?;
    let rate = parts[1]
        .replace(',', ".")
        .parse::<Decimal>()
        .map_err(|_| Fault(INVALID))?;
    require(rate > Decimal::ZERO, INVALID)?;
    c.execute("INSERT INTO currency_rates(base_currency,target_currency,units_per_base) VALUES(?,?,?) ON CONFLICT(base_currency,target_currency) DO UPDATE SET units_per_base=excluded.units_per_base,updated_at=CURRENT_TIMESTAMP",params![base,code,rate.normalize().to_string()])?;
    Ok(())
}

pub async fn handle(
    app: &App,
    chat: i64,
    cmd: &[&str],
    message: &Value,
    prior: &Value,
) -> Result<Value> {
    require(app.cfg.admin_ids.contains(&chat), "access_denied")?;
    let id = cmd.get(1).copied().unwrap_or("");
    let action = cmd[0];
    let back = btn("⬅️ К платежам", "admin_payments");
    if action == "admin_providers" {
        return db::run(&app.db, move |c| {
            let mut list = vec![];
            for &(id, _) in payment::PROVIDERS {
                list.push(vec![btn(
                    &format!("{} {}", mark(setting(c, &flag(id))? == "1"), label(id)),
                    &format!("admin_provider:{id}"),
                )]);
            }
            list.push(vec![back]);
            Ok(page("💳 Платёжные системы", list))
        })
        .await;
    }
    if action == "admin_rate_edit" {
        remember(app, chat, json!({"next":"admin_rate_save"})).await;
        return Ok(page(
            "Введите код валюты и количество её единиц за 1 единицу базовой валюты. Например <code>USD 0.01</code>.",
            vec![vec![back]],
        ));
    }
    if action == "admin_rate_save" {
        require(prior["next"] == action, INVALID)?;
        let txt = s(&message["text"]).to_owned();
        let result = db::run(&app.db, move |c| rate(c, &txt)).await;
        return Ok(page(
            if result.is_ok() {
                "✅ Курс изменён"
            } else {
                "Некорректная валюта или курс"
            },
            vec![vec![btn("💱 Курсы", "admin_rates")]],
        ));
    }
    if action.starts_with("admin_refs") {
        let level = id.parse::<i64>().unwrap_or_default();
        if action == "admin_refs_edit" {
            require((1..=3).contains(&level), INVALID)?;
            remember(
                app,
                chat,
                json!({"next":format!("admin_refs_save:{level}")}),
            )
            .await;
            return Ok(page(
                "Введите процент вознаграждения от 0 до 100.",
                vec![vec![btn("Отмена", "admin_refs")]],
            ));
        }
        let percent = s(&message["text"]).trim().parse::<i64>().unwrap_or(-1);
        let action = action.to_owned();
        if action == "admin_refs_save" {
            require(prior["next"] == format!("admin_refs_save:{level}"), INVALID)?;
        }
        return db::run(&app.db, move |c| {
            match action.as_str() {
                "admin_refs_toggle" => {
                    c.execute(
                        "UPDATE referral_levels SET enabled=1-enabled WHERE level_number=?",
                        [level],
                    )?;
                }
                "admin_refs_mode" => set(
                    c,
                    "referral_reward_type",
                    if setting(c, "referral_reward_type")? == "balance" {
                        "days"
                    } else {
                        "balance"
                    },
                )?,
                "admin_refs_on" => set(
                    c,
                    "referral_enabled",
                    if setting(c, "referral_enabled")? == "1" {
                        "0"
                    } else {
                        "1"
                    },
                )?,
                "admin_refs_save" if (0..=100).contains(&percent) => {
                    c.execute(
                        "UPDATE referral_levels SET percent=? WHERE level_number=?",
                        [percent, level],
                    )?;
                }
                _ => {}
            }
            let mut list = vec![
                vec![btn(
                    &format!(
                        "{} Реферальная программа",
                        mark(setting(c, "referral_enabled")? == "1")
                    ),
                    "admin_refs_on",
                )],
                vec![btn(
                    if setting(c, "referral_reward_type")? == "balance" {
                        "💳 Бонус на баланс"
                    } else {
                        "📅 Дни подписки"
                    },
                    "admin_refs_mode",
                )],
            ];
            for row in rows(c, "SELECT * FROM referral_levels ORDER BY level_number", [])? {
                let n = row["level_number"].clone();
                list.push(vec![
                    btn(
                        &format!("{} Уровень {n}", mark(row["enabled"] == 1)),
                        &format!("admin_refs_toggle:{n}"),
                    ),
                    btn(
                        &format!("✏️ {}%", row["percent"]),
                        &format!("admin_refs_edit:{n}"),
                    ),
                ])
            }
            list.push(vec![btn("⬅️ Маркетинг", "admin_marketing")]);
            Ok(page("Реферальные вознаграждения", list))
        })
        .await;
    }
    let &(method, fields) = payment::PROVIDERS
        .iter()
        .find(|p| p.0 == id)
        .ok_or(Fault(INVALID))?;
    let index = cmd.get(2).and_then(|s| s.parse::<usize>().ok());
    let field = index.and_then(|i| fields.split_whitespace().nth(i));
    if action == "admin_provider_edit" {
        let name = field.ok_or(Fault(INVALID))?;
        remember(
            app,
            chat,
            json!({"next":format!("admin_provider_save:{id}:{}",index.unwrap())}),
        )
        .await;
        return Ok(page(
            &format!(
                "{} · {}\nВведите новое значение. Отправьте <code>-</code>, чтобы очистить поле. Бот попытается удалить сообщение с реквизитами.",
                label(id),
                field_name(name)
            ),
            vec![vec![btn("Отмена", &format!("admin_provider:{id}"))]],
        ));
    }
    let next = if action == "admin_provider_save" {
        let key = field.ok_or(Fault(INVALID))?;
        require(prior["next"] == cmd.join(":"), INVALID)?;
        let _ = telegram::call(
            app,
            "deleteMessage",
            json!({"chat_id":chat,"message_id":message["message_id"]}),
        )
        .await;
        let Ok(v) = value(key, s(&message["text"])) else {
            return Ok(page(
                "Некорректное значение. Реквизиты не изменены.",
                vec![vec![btn("⬅️", &format!("admin_provider:{id}"))]],
            ));
        };
        Some((key, v))
    } else {
        None
    };
    let toggle = action == "admin_provider_toggle";
    db::run(&app.db, move |c| {
        let tx = c.transaction()?;
        if let Some((key, v)) = next {
            set(&tx, key, &v)?;
        }
        let enabled = flag(method);
        let mut complete = true;
        let mut kb = vec![];
        for (i, k) in fields.split_whitespace().enumerate() {
            let v = setting(&tx, k)?;
            complete &= !v.is_empty();
            let visible = if k.ends_with("_region")
                || k.ends_with("_currency")
                || k == "paypal_environment"
            {
                v.as_str()
            } else {
                ""
            };
            kb.push(vec![btn(
                &format!("{} {} {}", mark(!v.is_empty()), field_name(k), visible),
                &format!("admin_provider_edit:{method}:{i}"),
            )]);
        }
        let mut active = setting(&tx, &enabled)? == "1";
        if toggle || !complete {
            active = complete && !active;
            set(&tx, &enabled, if active { "1" } else { "0" })?;
        }
        kb.push(vec![btn(
            if active {
                "Выключить"
            } else {
                "Включить"
            },
            &format!("admin_provider_toggle:{method}"),
        )]);
        kb.push(vec![btn("⬅️ Способы оплаты", "admin_providers")]);
        tx.commit()?;
        Ok(page(
            &format!(
                "💳 {} · {}",
                label(method),
                if !complete {
                    "Заполните реквизиты"
                } else if active {
                    "Включено"
                } else {
                    "Выключено"
                }
            ),
            kb,
        ))
    })
    .await
}
#[test]
fn validate_configuration() -> Result<()> {
    let c = db::open(Path::new(":memory:"), "ru")?;
    rate(&c, "USD 0.0125")?;
    assert!(rate(&c, "USD 0").is_err());
    assert_eq!(
        one(
            &c,
            "SELECT units_per_base FROM currency_rates WHERE target_currency='USD'",
            []
        )?["units_per_base"],
        "0.0125"
    );
    assert_eq!(value("cards_currency", "rub")?, "RUB");
    assert!(value("paypal_environment", "demo").is_err());
    Ok(())
}
