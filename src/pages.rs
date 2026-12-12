use crate::*;
use std::collections::BTreeMap;
use telegram::{btn, page};

fn expand(text: &str, values: &BTreeMap<String, String>) -> String {
    static VAR: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"%([\pL\d_().=:-]+)%").unwrap());
    VAR.replace_all(text, |m: &regex::Captures| {
        values.get(&m[1]).cloned().unwrap_or_default()
    })
    .to_string()
}
fn money(v: &Value) -> String {
    format!(
        "{} {}",
        payment::amount(n(&v["payable_amount_minor"]), s(&v["base_currency"])),
        s(&v["base_currency"])
    )
}
fn key_vars(k: &Value, texts: &Value) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    let status = match s(&k["state"]) {
        "expired" | "disabled" => s(&texts["key.status.expired"]),
        "exhausted" => s(&texts["key.status.traffic_exhausted"]),
        "awaiting_first_use" => "⏳",
        "state_unavailable" => "❔",
        _ => s(&texts["key.status.active"]),
    };
    let traffic = &k["traffic"];
    let gb = |v: &Value| {
        s(&texts["format.traffic_gb"])
            .replace("%gb%", &format!("{:.2}", n(v) as f64 / 1073741824.0))
    };
    let used = &traffic["used_bytes"];
    let cap = &traffic["limit_bytes"];
    let amount = if n(cap) == 0 {
        s(&texts["key.traffic.used_unlimited"]).replace("%used%", &gb(used))
    } else {
        s(&texts["key.traffic.limited"])
            .replace("%used%", &gb(used))
            .replace("%limit%", &gb(cap))
            .replace(
                "%percent%",
                &(n(used).saturating_mul(100) / n(cap)).to_string(),
            )
    };
    let name = k["name"]
        .as_str()
        .map(html)
        .unwrap_or_else(|| s(&texts["key.name.default"]).replace("%key_id%", &k["id"].to_string()));
    for (field, val) in [
        ("name", name),
        ("status", status.into()),
        ("traffic", amount),
        ("server", html(k["server_name"].as_str().unwrap_or("—"))),
        ("tariff", html(s(&k["tariff_name"]))),
        (
            "expires_at",
            k["expires_at"]
                .as_str()
                .unwrap_or(if n(&k["first_use_duration_ms"]) > 0 {
                    "⏳"
                } else {
                    s(&texts["format.duration_unlimited"])
                })
                .to_string(),
        ),
    ] {
        vars.insert(format!("key(field={field})"), val);
    }
    vars
}
pub fn render(c: &Connection, app: &App, uid: i64, screen: &str, ctx: &Value) -> Result<Value> {
    let user = one(c, "SELECT * FROM users WHERE id=?", [uid])?;
    let chat = n(&user["telegram_id"]);
    let kid = n(&ctx["kid"]);
    let sid = n(&ctx["sid"]);
    let mut texts = json!({});
    for row in rows(
        c,
        "SELECT text_key,coalesce(text_custom,text_default) AS text FROM user_ui_texts",
        [],
    )? {
        texts[s(&row["text_key"])] = row["text"].clone();
    }
    let mut vars = BTreeMap::<String, String>::new();
    let mut items = vec![];
    let mut view = screen;
    let mut key = Value::Null;
    let mut action = BTreeMap::<String, String>::new();
    let mut slots = vec![];
    let mut offer = Value::Null;
    if matches!(
        screen,
        "main"
            | "my_keys"
            | "custom_profile"
            | "prepayment"
            | "payment_tariff_select"
            | "payment_method_select"
    ) {
        if matches!(screen, "custom_profile" | "my_keys") {
            for row in rows(
                c,
                "SELECT id FROM vpn_keys WHERE user_id=? ORDER BY id DESC LIMIT 90",
                [uid],
            )? {
                items.push(api::summary(c, uid, n(&row["id"]))?);
            }
            if screen == "my_keys" && items.is_empty() {
                view = "my_keys_empty";
            }
            let tpl = setting(c, "my_keys_item_template")?;
            vars.insert(
                "список_ключей".into(),
                items
                    .iter()
                    .map(|k| expand(&tpl, &key_vars(k, &texts)))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            );
            let active = items.iter().filter(|k| k["state"] != "expired").count();
            vars.insert("keys_total".into(), items.len().to_string());
            vars.insert("keys_active".into(), active.to_string());
            vars.insert("keys_expired".into(), (items.len() - active).to_string());
        }
        let catalog = api::catalog(
            c,
            uid,
            if matches!(screen, "payment_tariff_select" | "payment_method_select") {
                kid
            } else {
                0
            },
            false,
        )?;
        slots = catalog["tariffs"].as_array().cloned().unwrap_or_default();
        vars.insert(
            "tariffs".into(),
            slots
                .iter()
                .map(|t| format!("• <b>{}</b> — {}", html(s(&t["name"])), money(t)))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        if view == "payment_method_select" {
            let t = slots
                .iter()
                .find(|t| t["id"] == sid)
                .ok_or(Fault("tariff_unavailable"))?;
            vars.insert("payment_tariff".into(), html(s(&t["name"])));
            vars.insert("payment_amount".into(), money(t));
            let mut prefix = "pay";
            if kid > 0 {
                view = "payment_method_select_renewal";
                vars.extend(key_vars(&api::summary(c, uid, kid)?, &texts));
            }
            if ctx["partial"] == true {
                let base = s(&t["base_currency"]);
                let due = n(&t["payable_amount_minor"]);
                let paid = n(&user["personal_balance"]).max(0).min(due);
                if paid > 0 {
                    view = "payment_method_select_surcharge";
                    vars.insert(
                        "payment_balance_deduct".into(),
                        format!("{} {base}", payment::amount(paid, base)),
                    );
                    vars.insert(
                        "payment_remaining".into(),
                        format!("{} {base}", payment::amount(due - paid, base)),
                    );
                    prefix = "surcharge";
                }
            }
            for m in t["payment_methods"].as_array().unwrap() {
                let method = s(&m["id"]);
                if method == "balance"
                    && (n(&user["personal_balance"]) <= 0 || prefix == "surcharge")
                {
                    continue;
                }
                let id = if method == "balance" {
                    "btn_intent_balance".into()
                } else {
                    format!("btn_intent_provider_{method}")
                };
                action.insert(id, format!("{prefix}:{kid}:{sid}:{method}"));
            }
            action.insert("btn_intent_cancel".into(), "cmd_buy".into());
        }
    }
    if view == "trial" || view == "main" {
        let offers = api::offers(c, uid)?;
        if let Some(trial) = offers.iter().find(|r| {
            if kid == 0 {
                r["offer"]["is_primary"] == 1
            } else {
                r["offer"]["offer_id"] == kid
            }
        }) {
            offer = trial.clone();
            let o = &offer["offer"];
            let summary = s(&texts["trial.offer.summary"])
                .replace("%tariff%", &html(s(&o["tariff_name"])))
                .replace("%group%", &html(s(&o["group_name"])))
                .replace(
                    "%duration%",
                    &s(&texts["format.days_short"])
                        .replace("%days%", &o["duration_days"].to_string()),
                )
                .replace(
                    "%traffic%",
                    &s(&texts["format.traffic_gb"])
                        .replace("%gb%", &o["traffic_limit_gb"].to_string()),
                )
                .replace("%device_limit%", &o["max_ips"].to_string());
            vars.insert("trial_offer".into(), summary);
            vars.insert(
                "trial_eligibility".into(),
                s(&texts[format!("trial.eligibility.{}", s(&trial["scope"]))]).to_owned(),
            );
            action.insert(
                "btn_activate_trial".into(),
                format!("activate:{}", n(&o["offer_id"])),
            );
        }
        if view == "trial" && offer["eligible"] != true {
            view = "trial_already_used";
        }
    }
    if kid > 0 && (view.starts_with("key_") || view == "new_key_server_select") {
        key = api::summary(c, uid, kid)?;
        let owned = api::owned(c, uid, kid)?;
        vars.extend(key_vars(&key, &texts));
        vars.insert(
            "key(field=device_limit)".into(),
            owned["max_ips_override"]
                .as_i64()
                .unwrap_or(n(&owned["max_ips"]))
                .to_string(),
        );
        vars.insert(
            "selected_server".into(),
            html(s(
                &one(c, "SELECT name FROM servers WHERE id=?", [sid])?["name"],
            )),
        );
        let history = rows(
            c,
            "SELECT payment_type,created_at,payable_amount_minor,base_currency FROM payments WHERE user_id=? AND vpn_key_id=? AND status='paid' ORDER BY id DESC LIMIT 5",
            [uid, kid],
        )?;
        vars.insert(
            "key_history".into(),
            history
                .iter()
                .map(|p| {
                    format!(
                        "• {} · {} · {}",
                        s(&p["created_at"]),
                        html(s(&p["payment_type"])),
                        money(p)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        );
        for (verb, id) in [
            ("configure", "configure.start"),
            ("renew", "renew.start"),
            ("replace", "replace.start"),
            ("delete", "delete"),
            ("rename", "rename.start"),
        ] {
            if key["actions"][format!("key.{id}")]["allowed"] == true {
                action.insert(format!("btn_key_{verb}"), format!("{verb}:{kid}"));
            }
        }
        if key["devices_available"] == true {
            action.insert("btn_key_devices".into(), format!("devices:{kid}"));
        }
        action.insert("btn_key_devices_back".into(), format!("key:{kid}"));
        action.insert(
            "btn_key_flow_confirm".into(),
            format!("recreate:{kid}:{sid}"),
        );
        action.insert("btn_key_flow_back".into(), format!("key:{kid}"));
        if let Some(devices) = ctx["devices"].as_array() {
            let lines = devices
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    format!(
                        "{}. {} · {} {}",
                        i + 1,
                        html(s(&d["device_model"])),
                        html(s(&d["device_os"])),
                        html(s(&d["os_version"]))
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            vars.insert(
                "devices_list".into(),
                if lines.is_empty() {
                    s(&texts["key.devices.empty"]).into()
                } else {
                    lines
                },
            );
        }
    }
    let domain = setting(c, "telegram_link_domain")?;
    let referral = setting(c, "referral_enabled")? == "1";
    if view == "referral" {
        vars.insert(
            "referral_link".into(),
            format!(
                "https://{domain}/{}?start=ref_{}",
                setting(c, "web_bot_username")?,
                s(&user["referral_code"])
            ),
        );
        let stats = rows(
            c,
            "SELECT level,count(*) AS total,sum(total_reward_days) AS days,sum(total_reward_minor) AS reward FROM referral_stats WHERE referrer_id=? GROUP BY level",
            [uid],
        )?;
        vars.insert(
            "referral_stats".into(),
            stats
                .into_iter()
                .map(|t| {
                    format!(
                        "{} · 👥 {} · +{} 📅 · {}",
                        t["level"], t["total"], t["days"], t["reward"]
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    for (name, value) in [
        ("telegram_link_domain", domain),
        ("web_app_url", app.origin.clone()),
        ("user_name", html(s(&user["first_name"]))),
        ("telegram_id", chat.to_string()),
        ("user_id", chat.to_string()),
        ("user_username", html(s(&user["username"]))),
        ("user_registered_at", s(&user["created_at"]).into()),
        (
            "user_balance",
            format!(
                "{} {}",
                payment::amount(n(&user["personal_balance"]), &setting(c, "base_currency")?),
                setting(c, "base_currency")?
            ),
        ),
        (
            "ключ_для_копирования",
            format!("<code>{}</code>", html(s(&ctx["access"]["url"]))),
        ),
        ("promo_code", html(s(&ctx["promo"]["code"]))),
        (
            "discount_percent",
            n(&ctx["promo"]["discount_percent"]).to_string(),
        ),
    ] {
        vars.insert(name.into(), value);
    }
    let raw = one(
        c,
        "SELECT coalesce(text_custom,text_default) AS text,buttons_custom,buttons_default,coalesce(image_custom,image_default) AS media,coalesce(media_type_custom,media_type_default) AS kind FROM pages WHERE page_key=? AND page_kind IN ('core','custom','legacy_custom')",
        [view],
    )?;
    require(!raw.is_null(), "action_unavailable")?;
    if view == "my_keys_key_deleted" && !ctx["deleted"].is_null() {
        vars.extend(key_vars(&ctx["deleted"], &texts));
    }
    if view == "expired_keys_deleted" {
        vars.insert("retention_days".into(), ctx["retention_days"].to_string());
        vars.insert(
            "deleted_key_count".into(),
            ctx["deleted_key_count"].to_string(),
        );
        vars.insert("deleted_keys".into(), s(&ctx["deleted_keys"]).into());
    }
    vars.insert(
        "promo_discount".into(),
        n(&ctx["promo"]["discount_percent"]).to_string(),
    );
    vars.insert(
        "promo_expires_at".into(),
        html(s(&ctx["promo"]["expires_at"])),
    );
    let balance_enabled = api::balance_enabled(c)?;
    let base = setting(c, "base_currency")?;
    vars.insert("payment_base_currency".into(), html(&base));
    if view == "payment_method_select_topup" {
        let nominal = n(&ctx["nominal"]);
        require(balance_enabled && nominal > 0, "action_unavailable")?;
        let amount = format!("{} {base}", payment::amount(nominal, &base));
        vars.insert("payment_nominal".into(), amount.clone());
        vars.insert("payment_amount".into(), amount);
        for m in payment::methods(c, false, true)? {
            let method = s(&m["id"]);
            action.insert(
                format!("btn_intent_provider_{method}"),
                format!("fund:{nominal}:{method}"),
            );
        }
        action.insert("btn_intent_cancel".into(), "cmd_balance_topup".into());
    }
    let pay = &ctx["payment"];
    if let Some(id) = pay["order_id"].as_str() {
        let nominal = format!(
            "{} {}",
            payment::amount(n(&pay["nominal_amount_minor"]), s(&pay["base_currency"])),
            s(&pay["base_currency"])
        );
        let amount = format!(
            "{} {}",
            s(&pay["charge_amount"]),
            s(&pay["charge_currency"])
        );
        vars.insert("payment_tariff".into(), html(s(&pay["description"])));
        for name in ["payment_nominal", "платеж_номинал"] {
            vars.insert(name.into(), nominal.clone());
        }
        for name in ["payment_amount", "платеж_сумма"] {
            vars.insert(name.into(), amount.clone());
        }
        if kid > 0 {
            vars.extend(key_vars(&api::summary(c, uid, kid)?, &texts));
        }
        if pay["can_check"] == true {
            action.insert("btn_intent_check".into(), format!("order:{id}"));
        }
        action.insert("btn_intent_cancel".into(), format!("cancel:{id}"));
        action.insert("btn_intent_methods".into(), format!("methods:{id}"));
    }
    let text = expand(s(&raw["text"]), &vars);
    let buttons = editor::buttons(&raw);
    let mut keyboard = BTreeMap::<(i64, usize), Vec<Value>>::new();
    for x in buttons {
        let id = s(&x["id"]);
        if x["is_hidden"] == true {
            continue;
        }
        let mut group = vec![];
        let label = s(&x["label"]);
        let value = expand(s(&x["action_value"]), &vars);
        let mut add = |name: &str, data: &str| group.push(btn(name, data));
        match id {
            "btn_key_items" => {
                for k in &items {
                    let vars = key_vars(k, &texts);
                    add(
                        &label
                            .replace("%item_name%", s(&k["name"]))
                            .replace("%item_status_indicator%", &vars["key(field=status)"]),
                        &format!("key:{}", k["id"]),
                    );
                }
            }
            "btn_key_device_items" => {
                for d in ctx["devices"].as_array().into_iter().flatten() {
                    add(
                        &label.replace("%item_name%", s(&d["device_model"])),
                        &format!("device:{kid}:{}", s(&d["id"])),
                    );
                }
            }
            "btn_server_items" => {
                for row in key["servers"].as_array().into_iter().flatten() {
                    add(
                        &label.replace("%item_name%", s(&row["name"])),
                        &format!(
                            "{}:{kid}:{}",
                            if view == "new_key_server_select" {
                                "provision"
                            } else {
                                "confirm"
                            },
                            row["id"]
                        ),
                    );
                }
            }
            "btn_tariff_items" => {
                for row in &slots {
                    add(
                        &label
                            .replace("%item_name%", s(&row["name"]))
                            .replace("%item_price%", &money(row)),
                        &format!("tariff:{kid}:{}", row["id"]),
                    );
                }
            }
            "btn_key_show_subscription" => {
                if let Some(url) = ctx["access"]["url"].as_str() {
                    group.push(json!({"text":label,"url":url}));
                }
            }
            "btn_intent_open" if s(&pay["payment_url"]).starts_with("https://") => {
                group.push(json!({"text":label,"url":pay["payment_url"]}))
            }
            "btn_enter_promo" => add(label, "promo"),
            "btn_tariff_back" => add(label, "cmd_my_keys"),
            _ if action.contains_key(id) => add(label, &action[id]),
            _ => match s(&x["action_type"]) {
                "url" => {
                    if value.starts_with("https://")
                        || value.starts_with("http://")
                        || value.starts_with("tg://")
                    {
                        group.push(json!({"text":label,"url":value}));
                    }
                }
                "web_app" => {
                    if value.starts_with("https://") && app.ui.is_some() {
                        group.push(json!({"text":label,"web_app":{"url":value}}));
                    }
                }
                "internal" => {
                    if !(value == "cmd_trial" && offer["eligible"] != true
                        || value == "cmd_referral" && !referral
                        || value == "cmd_balance_topup" && !balance_enabled)
                    {
                        add(label, &value)
                    }
                }
                "page" => add(label, &format!("page:{value}")),
                _ => {}
            },
        }
        for (i, mut button) in group.into_iter().enumerate() {
            if matches!(s(&x["color"]), "primary" | "success" | "danger") {
                button["style"] = x["color"].clone();
            }
            if s(&button["callback_data"]).len() <= 64 && !s(&button["text"]).is_empty() {
                keyboard.entry((n(&x["row"]), i)).or_default().push(button);
            }
        }
    }
    let mut kb: Vec<_> = keyboard.into_values().collect();
    if view == "main" && app.cfg.admin_ids.contains(&chat) {
        kb.push(vec![btn("⚙️ Admin", "admin_panel")]);
    }
    let mut result = page(&text, kb);
    if !s(&raw["media"]).is_empty() {
        result["media"] = json!({"kind":raw["kind"],"file":raw["media"]});
    }
    Ok(result)
}
