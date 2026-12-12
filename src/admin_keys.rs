use crate::*;
use telegram::{btn, page, remember};

const BAD: &str = "invalid_request";
const WAIT: &str = "operation_pending";
fn terms(text: &str) -> Result<Value> {
    let f = text
        .split(['|', ' '])
        .filter(|x| !x.is_empty())
        .map(str::parse::<i64>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    require(
        f.len() == 3
            && (0..=10000000).contains(&f[0])
            && (0..=36500).contains(&f[1])
            && (0..=999).contains(&f[2]),
        BAD,
    )?;
    Ok(
        json!({"name":"Индивидуальный","traffic_limit_gb":f[0],"duration_days":f[1],"max_ips":f[2],"system_type":"admin_custom"}),
    )
}
fn custom(c: &Connection, gid: i64) -> Result<i64> {
    require(
        !one(c, "SELECT id FROM tariff_groups WHERE id=?", [gid])?.is_null(),
        BAD,
    )?;
    c.execute("INSERT OR IGNORE INTO tariffs(name,duration_days,is_active,is_visible,system_type,group_id) VALUES('Индивидуальный',0,0,0,'admin_custom',?)",[gid])?;
    Ok(one(
        c,
        "SELECT id FROM tariffs WHERE system_type='admin_custom' AND group_id=?",
        [gid],
    )?["id"]
        .as_i64()
        .ok_or(Fault(BAD))?)
}
fn version(k: &Value) -> String {
    digest(
        json!([
            k["user_id"],
            k["server_id"],
            k["sub_id"],
            k["expires_at"],
            k["tariff_id"],
            k["traffic_limit"],
            k["max_ips_override"]
        ])
        .to_string(),
    )
}
fn commit(c: &mut Connection, uid: i64, kid: i64, chat: i64, d: &Value) -> Result<(i64, String)> {
    let tx = c.transaction()?;
    let op = s(&d["op"]);
    let mut t = d["tariff"].clone();
    let mut id = kid;
    let mut old = Value::Null;
    let mut next = "admin-push";
    let mut days = n(&d["days"]);
    if op == "issue" {
        let gid = n(&d["group"]);
        require(
            api::servers(&tx, gid)?
                .iter()
                .any(|r| r["id"] == d["server"]),
            BAD,
        )?;
        t["id"] = json!(custom(&tx, gid)?);
        id = keys::draft(&tx, uid, &t)?;
        tx.execute("UPDATE vpn_keys SET traffic_limit_override=traffic_limit,max_ips_override=? WHERE id=?",[n(&t["max_ips"]),id])?;
        next = "";
    } else {
        old = api::owned(&tx, uid, kid)?;
        require(
            d["version"] == version(&old) && lifecycle::available(&tx, kid)?,
            WAIT,
        )?;
        require(
            old["first_use_duration_ms"].is_null() || op == "remove",
            "action_unavailable",
        )?;
        match op {
            "extend" => {
                require((0..=36500).contains(&days), BAD)?;
                tx.execute("UPDATE vpn_keys SET expires_at=CASE WHEN ?=0 THEN NULL ELSE datetime(max(unixepoch(),coalesce(unixepoch(expires_at),0))+86400*?,'unixepoch') END WHERE id=?",[days,days,kid])?;
            }
            "switch" => {
                let gid = n(&old["group_id"]);
                let is_custom = t["system_type"] == "admin_custom";
                if is_custom {
                    t["id"] = json!(custom(&tx, gid)?);
                } else {
                    let fresh = one(
                        &tx,
                        "SELECT * FROM tariffs WHERE id=? AND group_id=? AND system_type IS NULL AND is_deleted=0 AND duration_unit!='hour' AND activation_mode='immediate'",
                        [n(&t["id"]), gid],
                    )?;
                    require(fresh == t && !t.is_null(), "quote_changed")?;
                }
                days = n(&t["duration_days"]);
                let cap = n(&t["traffic_limit_gb"])
                    .checked_mul(1073741824)
                    .ok_or(Fault(BAD))?;
                tx.execute("UPDATE vpn_keys SET tariff_id=?,expires_at=CASE WHEN ?=0 THEN NULL ELSE datetime('now','+'||?||' days') END,
                            traffic_limit=?,traffic_limit_override=?,max_ips_override=? WHERE id=?",params![n(&t["id"]),days,days,cap,is_custom.then_some(cap),is_custom.then_some(n(&t["max_ips"])),kid])?;
                tx.execute("DELETE FROM key_entitlements WHERE key_id=?", [kid])?;
                next = "admin-reset";
            }
            "reset" => next = "admin-reset",
            "remove" => next = "admin-remove",
            _ => bail!(Fault(BAD)),
        }
        if next == "admin-reset" {
            tx.execute("DELETE FROM rust_traffic_offsets WHERE key_id=?", [kid])?;
            tx.execute("UPDATE vpn_keys SET traffic_used=0,traffic_notified_pct=100,traffic_updated_at=NULL WHERE id=?",[kid])?;
        }
        tx.execute("INSERT INTO rust_key_sync(key_id,reset_stage) VALUES(?,?) ON CONFLICT(key_id) DO UPDATE SET reset_stage=excluded.reset_stage,next_try=0",params![kid,next])?;
    }
    tx.execute("INSERT INTO key_operation_log(vpn_key_id,user_id,operation_type,delta_days,source,reference_type,reference_id,expires_before,expires_after)
        SELECT id,user_id,?,?,'admin','telegram',?,?,expires_at FROM vpn_keys WHERE id=?",params![op,days,chat.to_string(),old["expires_at"].as_str(),id])?;
    lifecycle::log(
        &tx,
        id,
        match op {
            "issue" => "key_created",
            "extend" => "key_renewed",
            "switch" => "key_plan_changed",
            "reset" => "key_traffic_reset",
            _ => "key_deleted",
        },
        s(&d["nonce"]),
        &json!({"user_id":uid,"actor":chat}),
    )?;
    tx.commit()?;
    Ok((id, next.into()))
}
async fn stage(app: &App, kid: i64, value: &'static str) -> Result<()> {
    db::run(&app.db, move |c| {
        c.execute(
            "UPDATE rust_key_sync SET reset_stage=? WHERE key_id=?",
            params![value, kid],
        )?;
        Ok(())
    })
    .await
}
pub async fn apply(app: &App, uid: i64, kid: i64) -> Result<()> {
    let (k, state) = db::run(&app.db, move |c| {
        Ok((
            api::owned(c, uid, kid)?,
            one(
                c,
                "SELECT reset_stage FROM rust_key_sync WHERE key_id=?",
                [kid],
            )?,
        ))
    })
    .await?;
    let action = s(&state["reset_stage"]);
    if !action.starts_with("admin-") {
        return Ok(());
    }
    if action == "admin-remove" {
        if n(&k["server_id"]) > 0 {
            keys::connect(app, &k)
                .await?
                .remove(s(&k["panel_email"]), s(&k["sub_id"]))
                .await?;
        }
        return db::run(&app.db, move |c| {
            let tx = c.transaction()?;
            lifecycle::forget(&tx, uid, kid)?;
            tx.commit()?;
            Ok(())
        })
        .await;
    }
    if n(&k["server_id"]) > 0 {
        if matches!(action, "admin-reset" | "admin-verify") {
            let p = keys::connect(app, &k).await?;
            let email = s(&k["panel_email"]);
            let v = p.record(email).await?;
            if !v.is_null() {
                let client = panel::Panel::client(&v);
                require(
                    client["subId"] == k["sub_id"]
                        && client["email"] == email
                        && !s(&k["sub_id"]).is_empty(),
                    "panel_identity_changed",
                )?;
                let escaped = panel::encode(email);
                if action == "admin-reset" {
                    stage(app, kid, "admin-verify").await?;
                    p.call(
                        "POST",
                        &format!("/panel/api/clients/resetTraffic/{escaped}"),
                        Value::Null,
                    )
                    .await?;
                } else {
                    let stats = p
                        .call(
                            "GET",
                            &format!("/panel/api/clients/traffic/{escaped}"),
                            Value::Null,
                        )
                        .await?;
                    require(stats["up"] == 0 && stats["down"] == 0, "reset_unconfirmed")?;
                }
            }
            stage(app, kid, "admin-push").await?;
        }
        lifecycle::provision(app, &k).await?;
    }
    stage(app, kid, "").await
}
fn card(c: &Connection, uid: i64, kid: i64) -> Result<Value> {
    let k = api::owned(c, uid, kid)?;
    let v = api::summary(c, uid, kid)?;
    let mut lines = vec![];
    let button = |name: &str, act: &str| btn(name, &format!("admin_k:{act}:{uid}:{kid}"));
    if v["state"] == "active" {
        lines.push(vec![button("📋 Показать подписку", "show")]);
    }
    if k["first_use_duration_ms"].is_null() {
        lines.push(vec![
            button("📅 Продлить", "extend"),
            button("📋 Сменить план", "plan"),
        ]);
        lines.push(vec![button("🔄 Сбросить трафик", "reset")]);
    }
    lines.push(vec![
        button("📜 История", "history"),
        button("🗑 Удалить", "remove"),
    ]);
    lines.push(vec![btn("⬅️ К пользователю", &format!("admin_user:{uid}"))]);
    let fmt = |v: &Value| format!("{:.2}", n(v) as f64 / 1073741824.);
    let limit = if n(&k["traffic_limit"]) == 0 {
        "∞".into()
    } else {
        fmt(&k["traffic_limit"])
    };
    let devices = k["max_ips_override"].as_i64().unwrap_or(n(&k["max_ips"]));
    let state = if !lifecycle::available(c, kid)? {
        "\n⏳ Есть незавершённая операция"
    } else {
        ""
    };
    Ok(page(
        &format!(
            "🔑 <b>#{kid} · {}</b>\n{} · {}\nСрок до {}\nТрафик {} / {limit} ГиБ\nУстройств {devices}{state}",
            html(s(&k["custom_name"])),
            html(s(&k["tariff_name"])),
            html(s(&k["server_name"])),
            html(
                v["expires_at"]
                    .as_str()
                    .unwrap_or(if n(&k["first_use_duration_ms"]) > 0 {
                        "первого подключения"
                    } else {
                        "∞"
                    })
            ),
            fmt(&k["traffic_used"])
        ),
        lines,
    ))
}
pub async fn handle(
    app: &App,
    chat: i64,
    args: &[&str],
    msg: &Value,
    prev: &Value,
) -> Result<Value> {
    let num = |i: usize| {
        args.get(i)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or_default()
    };
    let (uid, kid, tid, sid) = (num(2), num(3), num(4), num(5));
    let op = *args.get(1).ok_or(Fault(BAD))?;
    let account = format!("admin_user:{uid}");
    let card_path = format!("admin_k:card:{uid}:{kid}");
    let back = vec![btn("⬅️ Назад", if kid > 0 { &card_path } else { &account })];
    let cmd = |kind: &str| format!("admin_k:{kind}:{uid}:{kid}:{tid}:{sid}");
    let mut kb = vec![];
    if op == "confirm" {
        require(
            prev["nonce"] == *args.get(4).ok_or(Fault(BAD))?
                && !s(&prev["nonce"]).is_empty()
                && prev["uid"] == uid
                && prev["kid"] == kid,
            "access_denied",
        )?;
        let guard = keys::lock(uid).lock().await;
        let data = prev.clone();
        let (id, stage) = db::run(&app.db, move |c| commit(c, uid, kid, chat, &data)).await?;
        let ready = if stage.is_empty() {
            drop(guard);
            keys::mutate(
                app,
                uid,
                id,
                "configure",
                json!({"server_id":prev["server"]}),
                format!("grant-{}", s(&prev["nonce"])),
            )
            .await
            .is_ok()
        } else {
            apply(app, uid, id).await.is_ok()
        };
        return Ok(page(
            if ready {
                "✅ Изменения применены."
            } else {
                "⏳ Изменения записаны. Синхронизация с панелью ещё не завершена."
            },
            vec![vec![btn("К пользователю", &account)]],
        ));
    }
    if op == "card" {
        return db::run(&app.db, move |c| card(c, uid, kid)).await;
    }
    if op == "show" {
        let active = db::run(&app.db, move |c| api::summary(c, uid, kid)).await?;
        require(active["state"] == "active", "action_unavailable")?;
        let mut v = telegram::delivery(app, uid, kid, false).await?;
        v["reply_markup"]["inline_keyboard"] = json!([
            [v["reply_markup"]["inline_keyboard"][0][0]],
            back,
            [btn("На главную", "admin_panel")]
        ]);
        return Ok(v);
    }
    if op == "history" {
        let log=db::run(&app.db,move|c|rows(c,"SELECT operation_type,source,created_at FROM key_operation_log WHERE vpn_key_id=? AND user_id=? ORDER BY id DESC LIMIT 25",[kid,uid])).await?;
        let mut text = format!("📜 История подписки #{kid}");
        for v in log {
            text.push_str(&format!(
                "\n{} · {} · {}",
                html(s(&v["created_at"])),
                html(s(&v["operation_type"])),
                html(s(&v["source"]))
            ));
        }
        return Ok(page(&text, vec![back]));
    }
    if op == "issue" || op == "server" {
        let list = db::run(&app.db, move |c| {
            if tid == 0 {
                rows(
                    c,
                    "SELECT id,name FROM tariff_groups ORDER BY sort_order",
                    [],
                )
            } else {
                api::servers(c, tid)
            }
        })
        .await?;
        for v in list {
            let path = if tid == 0 {
                format!("admin_k:server:{uid}:0:{}", v["id"])
            } else {
                format!("admin_k:custom:{uid}:0:{tid}:{}", v["id"])
            };
            kb.push(vec![btn(s(&v["name"]), &path)]);
        }
        let title = if kb.is_empty() {
            "Нет доступных серверов"
        } else if tid == 0 {
            "Выберите группу"
        } else {
            "Выберите сервер"
        };
        kb.push(back);
        return Ok(page(title, kb));
    }
    if matches!(op, "extend" | "custom" | "coefficient") {
        let prompt = match op {
            "extend" => "Количество дней. Ноль снимает ограничение срока.",
            "coefficient" => "Индивидуальный реферальный коэффициент, например 1.5.",
            _ => {
                "Трафик в ГиБ, срок в днях и устройства через пробел. Например <code>50 30 3</code>. Ноль снимает ограничение."
            }
        };
        remember(app, chat, json!({"next":cmd(&format!("save_{op}"))})).await;
        return Ok(page(prompt, vec![back]));
    }
    if op.starts_with("save_") {
        require(prev["next"] == cmd(op), "access_denied")?;
    }
    let input = s(&msg["text"]).trim();
    if op == "save_coefficient" {
        let value = input.replace(',', ".").parse::<f64>()?;
        require((0.0..=100.0).contains(&value), BAD)?;
        db::run(&app.db, move |c| {
            require(
                c.execute(
                    "UPDATE users SET referral_coefficient=? WHERE id=? AND deletion_pending=0",
                    params![value, uid],
                )? == 1,
                BAD,
            )
        })
        .await?;
        return Ok(page("✅ Коэффициент изменён.", vec![back]));
    }
    let old = if kid > 0 {
        db::run(&app.db, move |c| api::owned(c, uid, kid)).await?
    } else {
        Value::Null
    };
    let gid = n(&old["group_id"]);
    if op == "plan" {
        for v in db::run(&app.db,move|c|rows(c,"SELECT id,name FROM tariffs WHERE system_type IS NULL AND group_id=? AND is_deleted=0 AND duration_unit!='hour' AND activation_mode='immediate' ORDER BY display_order",[gid])).await?{
            kb.push(vec![btn(s(&v["name"]),&format!("admin_k:select:{uid}:{kid}:{}",v["id"]))]);
        }
        kb.push(vec![btn("🛠 Индивидуальный план", &cmd("custom"))]);
        kb.push(back);
        return Ok(page("Выберите новый план", kb));
    }
    let nonce = token(10);
    let mut data = json!({"uid":uid,"kid":kid,"group":tid,"server":sid,"version":version(&old),"nonce":nonce,"op":op});
    let title = match op {
        "save_extend" => {
            let days = input.parse::<i64>()?;
            require((0..=36500).contains(&days), BAD)?;
            data["op"] = json!("extend");
            data["days"] = json!(days);
            if days == 0 {
                "Снять ограничение срока?".into()
            } else {
                format!("Продлить подписку #{kid} на {days} дн.?")
            }
        }
        "save_custom" | "select" => {
            let t = if op == "save_custom" {
                terms(input)?
            } else {
                db::run(&app.db,move|c|one(c,"SELECT * FROM tariffs WHERE id=? AND group_id=? AND is_deleted=0 AND system_type IS NULL",[tid,gid])).await?
            };
            require(!t.is_null(), BAD)?;
            data["op"] = json!(if kid == 0 { "issue" } else { "switch" });
            data["tariff"] = t.clone();
            format!(
                "{}\n{} · {} ГиБ · {} дн. · {} устройств",
                if kid == 0 {
                    "Выдать подписку?"
                } else {
                    "Заменить план с текущего момента и сбросить расход?"
                },
                html(s(&t["name"])),
                t["traffic_limit_gb"],
                t["duration_days"],
                t["max_ips"]
            )
        }
        "reset" => format!("Обнулить расход подписки #{kid} без изменения срока и лимита?"),
        "remove" => format!("Удалить подписку #{kid} из базы и панели?"),
        _ => bail!(Fault(BAD)),
    };
    remember(app, chat, data).await;
    Ok(page(
        &title,
        vec![
            vec![btn(
                "✅ Подтвердить",
                &format!("admin_k:confirm:{uid}:{kid}:{nonce}"),
            )],
            back,
        ],
    ))
}
#[test]
fn admin_terms_and_usage() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let uid = db::user(&c, &Value::Null, "")?;
    c.execute(
        "INSERT INTO vpn_keys(user_id,tariff_id,traffic_used,traffic_limit) VALUES(?,1,120,400)",
        [uid],
    )?;
    let k = api::owned(&c, uid, 1)?;
    let mut d = json!({"op":"extend","nonce":"1","version":version(&k),"days":5});
    commit(&mut c, uid, 1, 77, &d)?;
    let k = api::owned(&c, uid, 1)?;
    assert_eq!(k["traffic_used"], 120);
    assert_eq!(k["traffic_limit"], 400);
    assert!(n(&k["deadline"]) > now());
    assert!(commit(&mut c, uid, 1, 77, &d).is_err());
    c.execute("UPDATE rust_key_sync SET reset_stage=''", [])?;
    d = json!({"op":"switch","nonce":"2","version":version(&k),"tariff":terms("50 0 3")?});
    commit(&mut c, uid, 1, 77, &d)?;
    let k = api::owned(&c, uid, 1)?;
    assert_eq!(k["traffic_used"], 0);
    assert_eq!(n(&k["traffic_limit"]), 50 * 1073741824);
    assert_eq!(k["max_ips_override"], 3);
    assert!(k["deadline"].is_null());
    Ok(())
}
