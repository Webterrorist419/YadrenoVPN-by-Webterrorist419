//! Durable account deletion. A failed panel operation leaves the account fenced
//! for a retry. A snapshot is checked again before any local records are removed.
use crate::*;
use panel::Panel;

const PENDING: &str = "operation_pending";
const REFUSED: &str = "account_protected";

#[derive(Clone, Copy)]
struct Policy {
    cutoff: i64,
    run: i64,
}

#[derive(PartialEq, Clone)]
struct Snapshot {
    accounts: String,
    keys: Vec<Value>,
    payment_count: i64,
    telegram: Option<i64>,
}
fn snapshot(c: &Connection, uid: i64, admins: &[i64], policy: Option<Policy>) -> Result<Snapshot> {
    require(uid > 0, "not_found")?;
    let group=rows(c,"WITH RECURSIVE accounts(id) AS (
        SELECT id FROM users WHERE id=? AND merged_into_user_id IS NULL
        UNION SELECT u.id FROM users u JOIN accounts a ON u.merged_into_user_id=a.id)
        SELECT u.id,u.telegram_id,u.personal_balance,coalesce(u.last_activity_at,unixepoch(u.created_at)) AS active,
        u.deletion_pending,u.auto_deletion_pending FROM users u JOIN accounts a ON u.id=a.id ORDER BY u.id",[uid])?;
    require(!group.is_empty(), "not_found")?;
    let mut telegram = None;
    for user in &group {
        if user["id"] == uid {
            telegram = user["telegram_id"].as_i64()
        }
        require(!admins.contains(&n(&user["telegram_id"])), REFUSED)?;
        if let Some(policy) = policy {
            require(
                user["active"].as_i64().is_some_and(|t| t <= policy.cutoff)
                    && n(&user["personal_balance"]) <= 0
                    && (user["deletion_pending"] == 0 || user["auto_deletion_pending"] == 1),
                REFUSED,
            )?;
        }
    }
    let accounts = json!(group.iter().map(|u| n(&u["id"])).collect::<Vec<_>>()).to_string();
    let keys = rows(
        c,
        "SELECT id,user_id,server_id,panel_email,sub_id FROM vpn_keys WHERE user_id IN(SELECT value FROM json_each(?)) ORDER BY id",
        [&accounts],
    )?;
    let payment_count = c.query_row(
        "SELECT count(*) FROM payments WHERE user_id IN(SELECT value FROM json_each(?))",
        [&accounts],
        |r| r.get(0),
    )?;
    require(one(c,"SELECT 1 FROM account_operations WHERE user_id IN(SELECT value FROM json_each(?1)) AND result_json IS NULL
        UNION ALL SELECT 1 FROM panel_identity_renames WHERE user_id IN(SELECT value FROM json_each(?1)) AND state!='done' LIMIT 1",[&accounts])?.is_null(),PENDING)?;
    require(one(c,"SELECT 1 FROM vpn_keys k JOIN vpn_keys other ON other.server_id=k.server_id AND k.panel_email=other.panel_email COLLATE NOCASE
        WHERE k.user_id IN(SELECT value FROM json_each(?1)) AND other.user_id NOT IN(SELECT value FROM json_each(?1)) LIMIT 1",[&accounts])?.is_null(),REFUSED)?;
    if let Some(policy) = policy {
        require(one(c,"SELECT 1 FROM vpn_keys k WHERE k.user_id IN(SELECT value FROM json_each(?1)) AND (
            coalesce(k.panel_last_activity_at,0)>?2 OR
            (k.first_use_duration_ms IS NOT NULL AND (coalesce(k.panel_term_expiry_ms,0)<=0 OR k.panel_term_expiry_ms>unixepoch()*1000)) OR
            (k.first_use_duration_ms IS NULL AND coalesce(unixepoch(k.expires_at),9223372036854775807)>unixepoch()) OR
            (k.server_id IS NULL AND EXISTS(SELECT 1 FROM payments p WHERE p.vpn_key_id=k.id AND p.status='paid')))
            UNION ALL SELECT 1 FROM payments p LEFT JOIN payment_provider_orders r ON p.order_id=r.order_id
            WHERE p.user_id IN(SELECT value FROM json_each(?1)) AND (coalesce(p.status,'') NOT IN ('paid','cancelled','canceled','failed','refunded')
            OR (p.status='paid' AND (coalesce(p.fulfillment_status,'')!='completed' OR unixepoch(p.paid_at)>?2))
            OR r.status IN('refund_pending','refunding','pending_refund') OR (r.status IN ('pending','processing') AND p.status!='paid')) LIMIT 1",params![accounts,policy.cutoff])?.is_null(),REFUSED)?;
    }
    Ok(Snapshot {
        accounts,
        keys,
        payment_count,
        telegram,
    })
}

fn fence(c: &Connection, snap: &Snapshot, auto: bool) -> Result<()> {
    c.execute("UPDATE users SET is_banned=1,deletion_pending=1,auto_deletion_pending=? WHERE id IN(SELECT value FROM json_each(?))",params![auto,snap.accounts])?;
    c.execute("UPDATE account_sessions SET revoked_at=unixepoch() WHERE revoked_at IS NULL AND user_id IN(SELECT value FROM json_each(?))",[&snap.accounts])?;
    Ok(())
}
fn finish(c: &Connection, snap: &Snapshot, policy: Option<Policy>) -> Result<()> {
    let run = |sql: &str| c.execute(sql, [&snap.accounts]);
    require(one(c,"SELECT 1 FROM users WHERE id IN(SELECT value FROM json_each(?)) AND deletion_pending=0",[&snap.accounts])?.is_null(),PENDING)?;
    run("UPDATE users SET referred_by=NULL WHERE referred_by IN(SELECT value FROM json_each(?))")?;
    run("DELETE FROM account_link_requests WHERE user_id IN(SELECT value FROM json_each(?1)) OR target_user_id IN(SELECT value FROM json_each(?1))
        OR session_hash IN(SELECT token_hash FROM account_sessions WHERE user_id IN(SELECT value FROM json_each(?1)))")?;
    for table in ["account_operations", "payment_offers"] {
        run(&format!(
            "UPDATE {table} SET order_id=NULL WHERE order_id IN(SELECT order_id FROM payments WHERE user_id IN(SELECT value FROM json_each(?)))"
        ))?;
    }
    run(
        "UPDATE payments SET vpn_key_id=NULL WHERE vpn_key_id IN(SELECT id FROM vpn_keys WHERE user_id IN(SELECT value FROM json_each(?)))",
    )?;
    run(
        "DELETE FROM notification_log WHERE vpn_key_id IN(SELECT id FROM vpn_keys WHERE user_id IN(SELECT value FROM json_each(?)))",
    )?;
    run("DELETE FROM vpn_keys WHERE user_id IN(SELECT value FROM json_each(?))")?;
    if policy.is_none() {
        run(
            "DELETE FROM payment_order_terms WHERE order_id IN(SELECT order_id FROM payments WHERE user_id IN(SELECT value FROM json_each(?)))",
        )?;
        run("DELETE FROM payments WHERE user_id IN(SELECT value FROM json_each(?))")?;
        run("DELETE FROM balance_operations WHERE user_id IN(SELECT value FROM json_each(?))")?;
    } else if snap.payment_count > 0 {
        c.execute("INSERT OR IGNORE INTO users(id,is_banned,merged_into_user_id,account_name) VALUES(0,1,0,'Архив платежей')",[])?;
        run(
            "UPDATE payments SET user_id=0,success_target_json='{}',cancel_target_json='{}' WHERE user_id IN(SELECT value FROM json_each(?))",
        )?;
    }
    run(
        "DELETE FROM referral_stats WHERE referrer_id IN(SELECT value FROM json_each(?1)) OR referral_id IN(SELECT value FROM json_each(?1))",
    )?;
    run(
        "DELETE FROM extension_core_operations WHERE target_user_id IN(SELECT value FROM json_each(?))",
    )?;
    for table in [
        "account_operations",
        "payment_offers",
        "auth_challenges",
        "account_sessions",
        "account_credentials",
        "module_uploads",
        "module_webhook_bindings",
        "key_operation_log",
        "extension_scheduled_tasks",
        "promo_link_visits",
    ] {
        run(&format!(
            "DELETE FROM {table} WHERE user_id IN(SELECT value FROM json_each(?))"
        ))?;
    }
    let expected: Vec<i64> = serde_json::from_str(&snap.accounts)?;
    require(
        run("DELETE FROM users WHERE id IN(SELECT value FROM json_each(?))")? == expected.len(),
        PENDING,
    )?;
    if let Some(p) = policy {
        c.execute(
            "UPDATE account_cleanup_runs SET removed=removed+1 WHERE id=?",
            [p.run],
        )?;
    }
    Ok(())
}
async fn verify_expired(panel: &Panel, k: &Value, cutoff: i64) -> Result<()> {
    let email = s(&k["panel_email"]);
    let v = panel.record(email).await?;
    if v.is_null() {
        return Ok(());
    }
    let record = Panel::client(&v);
    require(
        record["email"] == email && record["subId"] == k["sub_id"],
        REFUSED,
    )?;
    let stats = panel
        .call(
            "GET",
            &format!("/panel/api/clients/traffic/{}", panel::encode(email)),
            Value::Null,
        )
        .await?;
    for row in [record, &stats] {
        require(
            row["enable"] == false && (1..=now() * 1000).contains(&n(&row["expiryTime"])),
            REFUSED,
        )?;
    }
    let last = panel::integer(&stats["lastOnline"]);
    require(
        (if last > 100_000_000_000 {
            last / 1000
        } else {
            last
        }) <= cutoff,
        REFUSED,
    )
}
async fn remove(
    app: &App,
    uid: i64,
    policy: Option<Policy>,
    confirmed: Option<String>,
) -> Result<()> {
    let _account = keys::lock(uid).lock().await;
    let admins = app.cfg.admin_ids.clone();
    let expected = db::run(&app.db, move |c| snapshot(c, uid, &admins, policy)).await?;
    if let Some(proof) = confirmed {
        require(proof == fingerprint(&expected), PENDING)?;
    }
    let mut remotes = vec![];
    for k in &expected.keys {
        if n(&k["server_id"]) <= 0 {
            continue;
        }
        let email = s(&k["panel_email"]).to_lowercase();
        if !(email.starts_with("user_") || email.starts_with("site_")) {
            require(policy.is_none(), REFUSED)?;
            continue;
        }
        require(!s(&k["sub_id"]).is_empty(), REFUSED)?;
        if let Some(p) = policy {
            verify_expired(&keys::connect(app, k).await?, k, p.cutoff).await?;
        }
        remotes.push(k.clone());
    }
    let admins = app.cfg.admin_ids.clone();
    let initial = expected.clone();
    db::run(&app.db, move |c| {
        let tx = c.transaction()?;
        require(snapshot(&tx, uid, &admins, policy)? == initial, PENDING)?;
        fence(&tx, &initial, policy.is_some())?;
        tx.commit()?;
        Ok(())
    })
    .await?;
    for k in remotes {
        let panel = keys::connect(app, &k).await?;
        let name = s(&k["panel_email"]);
        panel.remove(name, s(&k["sub_id"])).await?;
        require(panel.record(name).await?.is_null(), "panel_unavailable")?;
    }
    let admins = app.cfg.admin_ids.clone();
    db::run(&app.db, move |c| {
        let tx = c.transaction()?;
        require(snapshot(&tx, uid, &admins, policy)? == expected, PENDING)?;
        finish(&tx, &expected, policy)?;
        tx.commit()?;
        Ok(())
    })
    .await
}
fn fingerprint(v: &Snapshot) -> String {
    digest(json!([v.accounts, v.keys, v.payment_count, v.telegram]).to_string())
}
pub async fn dialog(
    app: &App,
    chat: i64,
    uid: i64,
    confirm: Option<&str>,
    previous: &Value,
) -> Result<Value> {
    use telegram::{btn, page};
    require(app.cfg.admin_ids.contains(&chat), "access_denied")?;
    let back = format!("admin_user:{uid}");
    if let Some(proof) = confirm {
        require(
            previous["confirm"] == proof && previous["uid"] == uid && !proof.is_empty(),
            REFUSED,
        )?;
        let result = remove(app, uid, None, Some(s(&previous["snapshot"]).to_owned())).await;
        return Ok(if result.is_ok() {
            page(
                "✅ Аккаунт удалён",
                vec![vec![btn("👥 Пользователи", "admin_users")]],
            )
        } else {
            page(
                "Удаление не завершено. Проверьте состояние 3x-ui и незавершённые операции. Повторите удаление из карточки пользователя.",
                vec![vec![btn("⬅️", &back)]],
            )
        });
    }
    let admins = app.cfg.admin_ids.clone();
    let snap = match db::run(&app.db, move |c| snapshot(c, uid, &admins, None)).await {
        Ok(v) => v,
        Err(_) => {
            return Ok(page(
                "Удаление недоступно. Проверьте права пользователя и незавершённые операции.",
                vec![vec![btn("⬅️", &back)]],
            ));
        }
    };
    let nonce = token(12);
    telegram::remember(
        app,
        chat,
        json!({"uid":uid,"confirm":nonce,"snapshot":fingerprint(&snap)}),
    )
    .await;
    let text = format!(
        "Удалить аккаунт <b>#{uid}</b> и его данные без возможности восстановления?\nПодписок — {}. Платежей — {}. Бот также удалит связанных клиентов из 3x-ui.",
        snap.keys.len(),
        snap.payment_count
    );
    Ok(page(
        &text,
        vec![
            vec![
                json!({"text":"Удалить аккаунт","style":"danger","callback_data":format!("admin_remove_ok:{uid}:{nonce}")}),
            ],
            vec![btn("Отмена", &back)],
        ],
    ))
}

pub async fn scheduled(app: &App) -> Result<()> {
    let policy=db::run(&app.db,|c|{
        if setting(c,"account_cleanup_enabled")?!="1"{return Ok(None)}
        let bounded=|key,default|->Result<i64>{Ok(setting(c,key)?.parse::<i64>().ok().filter(|n|(1..=3650).contains(n)).unwrap_or(default)*86400)};
        let cutoff=now()-bounded("account_cleanup_days",30)?;
        let interval=bounded("account_cleanup_interval",1)?;
        let inserted=c.execute("INSERT INTO account_cleanup_runs(started_at) SELECT unixepoch() WHERE NOT EXISTS(SELECT 1 FROM account_cleanup_runs WHERE started_at>unixepoch()-?)",[interval])?;
        Ok((inserted==1).then_some(Policy{cutoff,run:c.last_insert_rowid()}))
    }).await?;
    let Some(policy) = policy else { return Ok(()) };
    let mut after = 0;
    loop {
        let batch=db::run(&app.db,move|c|rows(c,"SELECT id FROM users WHERE id>? AND merged_into_user_id IS NULL AND coalesce(personal_balance,0)<=0 AND (deletion_pending=0 OR auto_deletion_pending=1) AND coalesce(last_activity_at,unixepoch(created_at))<=? ORDER BY id LIMIT 80",[after,policy.cutoff])).await?;
        if batch.is_empty() {
            break;
        }
        for u in batch {
            after = n(&u["id"]);
            let result = remove(app, after, Some(policy), None).await;
            let deferred = result.as_ref().err().is_some_and(|e| {
                e.downcast_ref::<Fault>()
                    .is_some_and(|x| x.0 == REFUSED || x.0 == PENDING)
            });
            let error = result.is_err() && !deferred;
            db::run(&app.db,move|c|{
                c.execute("UPDATE account_cleanup_runs SET examined=examined+1,deferred=deferred+?,errors=errors+? WHERE id=?",params![deferred,error,policy.run])?;
                Ok(())
            }).await?;
        }
    }
    db::run(&app.db, move |c| {
        c.execute(
            "UPDATE account_cleanup_runs SET finished_at=unixepoch() WHERE id=?",
            [policy.run],
        )?;
        Ok(())
    })
    .await
}

#[test]
fn protects_admins_and_accounts_with_money() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let owner = db::user(&c, &json!({"id":100}), "")?;
    let other = db::user(&c, &json!({"id":101}), "")?;
    assert!(snapshot(&c, owner, &[100], None).is_err());
    let p = Policy {
        cutoff: now() - 86400,
        run: 1,
    };
    assert!(snapshot(&c, other, &[100], Some(p)).is_err());
    c.execute(
        "UPDATE users SET personal_balance=15,last_activity_at=unixepoch()-360000 WHERE id=?",
        [other],
    )?;
    assert!(snapshot(&c, other, &[100], Some(p)).is_err());
    c.execute("UPDATE users SET personal_balance=0 WHERE id=?", [other])?;
    let snap = snapshot(&c, other, &[100], Some(p))?;
    let tx = c.transaction()?;
    fence(&tx, &snap, true)?;
    finish(&tx, &snap, Some(p))?;
    tx.commit()?;
    assert_eq!(one(&c, "SELECT count(*) AS cnt FROM users", [])?["cnt"], 1);
    assert_eq!(one(&c, "SELECT id FROM users", [])?["id"], owner);
    db::check(&c)
}
