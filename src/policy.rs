//! Persist requested access changes and monthly traffic resets across restarts.
use crate::*;

fn ban(c: &mut Connection, uid: i64, banned: bool, admins: &[i64]) -> Result<()> {
    let tx = c.transaction()?;
    let u = one(
        &tx,
        "SELECT telegram_id FROM users WHERE id=? AND deletion_pending=0 AND merged_into_user_id IS NULL",
        [uid],
    )?;
    require(
        !u.is_null() && !admins.contains(&n(&u["telegram_id"])),
        "access_denied",
    )?;
    tx.execute(
        "UPDATE users SET is_banned=? WHERE id=?",
        params![banned, uid],
    )?;
    if banned {
        tx.execute("UPDATE account_sessions SET revoked_at=unixepoch() WHERE user_id=? AND revoked_at IS NULL",[uid])?;
    }
    tx.execute("INSERT INTO rust_key_sync(key_id,access_dirty) SELECT id,1 FROM vpn_keys WHERE user_id=? AND server_id IS NOT NULL
        ON CONFLICT(key_id) DO UPDATE SET access_dirty=1,next_try=0",[uid])?;
    tx.commit()?;
    Ok(())
}
pub async fn change_access(app: &App, uid: i64, banned: bool) -> Result<i64> {
    let _lock = keys::lock(uid).lock().await;
    let admins = app.cfg.admin_ids.clone();
    let pending=db::run(&app.db,move|c|{
        ban(c,uid,banned,&admins)?;
        rows(c,"SELECT k.id FROM vpn_keys k JOIN rust_key_sync s ON s.key_id=k.id WHERE k.user_id=? AND s.access_dirty=1",[uid])
    }).await?;
    let mut errors = 0;
    for item in pending {
        if apply_access(app, uid, n(&item["id"])).await.is_err() {
            errors += 1;
        }
    }
    Ok(errors)
}
async fn apply_access(app: &App, uid: i64, kid: i64) -> Result<()> {
    let key = db::run(&app.db, move |c| {
        let mut key = api::owned(c, uid, kid)?;
        key["hwid"] = json!(setting(c, "device_limit_mode")? == "hwid");
        Ok(key)
    })
    .await?;
    if n(&key["server_id"]) > 0 {
        keys::connect(app, &key)
            .await?
            .update_access(&key, false)
            .await?;
    }
    db::run(&app.db, move |c| {
        c.execute(
            "UPDATE rust_key_sync SET access_dirty=0 WHERE key_id=?",
            [kid],
        )?;
        Ok(())
    })
    .await
}
fn schedule(c: &mut Connection, date: &str) -> Result<()> {
    if !date.ends_with("-01") {
        return Ok(());
    }
    let month = &date[..7];
    let tx = c.transaction()?;
    if setting(&tx, "rust_monthly_scheduled")? == month {
        return Ok(());
    }
    tx.execute("INSERT INTO rust_key_sync(key_id,month,reset_stage)
        SELECT k.id,?,'pending' FROM vpn_keys k
        JOIN tariffs t ON t.id=k.tariff_id
        LEFT JOIN key_entitlements ke ON ke.key_id=k.id
        JOIN tariff_groups g ON g.id=coalesce(json_extract(ke.tariff_json,'$.group_id'),t.group_id)
        JOIN users u ON u.id=k.user_id AND u.deletion_pending=0
        WHERE g.monthly_traffic_reset_enabled=1 AND k.first_use_duration_ms IS NULL
            AND (k.expires_at IS NULL OR datetime(k.expires_at)>CURRENT_TIMESTAMP)
        ON CONFLICT(key_id) DO UPDATE SET month=excluded.month,reset_stage='pending',next_try=0 WHERE rust_key_sync.month<>excluded.month AND rust_key_sync.reset_stage=''",[month])?;
    set(&tx, "rust_monthly_scheduled", month)?;
    tx.commit()?;
    Ok(())
}
fn limit(c: &Connection, id: i64) -> Result<Option<i64>> {
    let v=one(c,"SELECT CASE WHEN t.system_type='admin_custom' THEN coalesce(k.traffic_limit_override,k.traffic_limit,0)
            ELSE coalesce(json_extract(ke.tariff_json,'$.traffic_limit_gb'),t.traffic_limit_gb,0)*1073741824 END AS cap
        FROM vpn_keys k JOIN tariffs t ON t.id=k.tariff_id
        LEFT JOIN key_entitlements ke ON ke.key_id=k.id
        JOIN tariff_groups g ON g.id=coalesce(json_extract(ke.tariff_json,'$.group_id'),t.group_id)
        WHERE k.id=? AND g.monthly_traffic_reset_enabled=1 AND k.first_use_duration_ms IS NULL
        AND (k.expires_at IS NULL OR datetime(k.expires_at)>CURRENT_TIMESTAMP)",[id])?;
    if v.is_null() {
        return Ok(None);
    }
    Ok(Some(
        v["cap"]
            .as_i64()
            .filter(|v| *v >= 0)
            .ok_or(Fault("invalid_request"))?,
    ))
}
async fn stage(app: &App, kid: i64, target: &'static str) -> Result<()> {
    db::run(&app.db, move |c| {
        c.execute(
            "UPDATE rust_key_sync SET reset_stage=? WHERE key_id=?",
            params![target, kid],
        )?;
        Ok(())
    })
    .await
}
async fn monthly(app: &App, uid: i64, kid: i64, state: &str) -> Result<()> {
    let (mut key, cap) = db::run(&app.db, move |c| {
        Ok((api::owned(c, uid, kid)?, limit(c, kid)?))
    })
    .await?;
    let Some(cap) = cap else {
        return stage(app, kid, "").await;
    };
    let email = s(&key["panel_email"]).to_string();
    if n(&key["server_id"]) > 0 {
        let panel = keys::connect(app, &key).await?;
        let v = panel.record(&email).await?;
        let client = panel::Panel::client(&v);
        require(
            !s(&key["sub_id"]).is_empty()
                && client["subId"] == key["sub_id"]
                && client["email"] == email,
            "panel_identity_changed",
        )?;
        let encoded = panel::encode(&email);
        if state == "pending" {
            // An ambiguous HTTP result must never trigger a second quota grant.
            stage(app, kid, "verify").await?;
            panel
                .call(
                    "POST",
                    &format!("/panel/api/clients/resetTraffic/{encoded}"),
                    Value::Null,
                )
                .await?;
            stage(app, kid, "apply").await?;
        } else if state == "verify" {
            let t = panel
                .call(
                    "GET",
                    &format!("/panel/api/clients/traffic/{encoded}"),
                    Value::Null,
                )
                .await?;
            require(t["up"] == 0 && t["down"] == 0, "reset_unconfirmed")?;
            stage(app, kid, "apply").await?;
        }
        key["carried"] = json!(0);
        key["traffic_used"] = json!(0);
        key["traffic_limit"] = json!(cap);
        panel.renew(&key).await?;
    }
    db::run(&app.db,move|c|{
        let tx=c.transaction()?;
        require(tx.execute("UPDATE vpn_keys SET traffic_used=0,traffic_limit=?,traffic_notified_pct=100,traffic_updated_at=CURRENT_TIMESTAMP WHERE id=? AND user_id=? AND sub_id IS ?",params![cap,kid,uid,key["sub_id"].as_str()])?==1,"action_unavailable")?;
        tx.execute("DELETE FROM rust_traffic_offsets WHERE key_id=?",[kid])?;
        tx.execute("UPDATE rust_key_sync SET reset_stage='' WHERE key_id=?",[kid])?;
        tx.commit()?;
        Ok(())
    }).await
}
pub async fn run(app: &App) -> Result<()> {
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let tasks=db::run(&app.db,move|c|{
        schedule(c,&date)?;
        rows(c,"SELECT k.id,k.user_id,x.access_dirty,x.reset_stage FROM rust_key_sync x
            JOIN vpn_keys k ON k.id=x.key_id JOIN users u ON u.id=k.user_id AND u.deletion_pending=0
            WHERE x.next_try<=unixepoch() AND (x.access_dirty=1 OR x.reset_stage!='')
            AND NOT EXISTS(SELECT 1 FROM panel_identity_renames r WHERE r.key_id=k.id AND r.state!='done')
            AND NOT EXISTS(SELECT 1 FROM account_operations a WHERE a.user_id=k.user_id AND a.kind LIKE 'key.%' AND a.result_json IS NULL AND json_extract(a.request_json,'$.inputs.key_id')=k.id)
            AND (x.access_dirty=1 OR NOT EXISTS(SELECT 1 FROM payments p WHERE p.vpn_key_id=k.id AND p.purpose='key_renewal' AND (p.status='pending' OR (p.status='paid' AND p.fulfillment_status='pending'))))
            ORDER BY x.access_dirty DESC,x.next_try,k.id LIMIT 128",[])
    }).await?;
    for task in tasks {
        let (uid, kid) = (n(&task["user_id"]), n(&task["id"]));
        let _guard = keys::lock(uid).lock().await;
        let state = s(&task["reset_stage"]);
        if task["access_dirty"] == 1 && apply_access(app, uid, kid).await.is_err()
            || if state.starts_with("admin-") {
                admin_keys::apply(app, uid, kid).await.is_err()
            } else {
                !state.is_empty() && monthly(app, uid, kid, state).await.is_err()
            }
        {
            tracing::warn!(kid, "panel access or quota synchronization deferred");
            db::run(&app.db, move |c| {
                c.execute(
                    "UPDATE rust_key_sync SET next_try=unixepoch()+300 WHERE key_id=?",
                    [kid],
                )?;
                Ok(())
            })
            .await?;
        }
    }
    Ok(())
}
#[test]
fn month_is_reserved_once_and_bans_are_idempotent() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let uid = db::user(&c, &json!({"id":77}), "")?;
    c.execute("INSERT INTO servers(name,host,port,web_base_path,login,password) VALUES('QA','localhost',19245,'/','','')",[])?;
    c.execute("INSERT INTO tariffs(name,duration_days,group_id,price_minor,traffic_limit_gb) VALUES('monthly',30,1,100,5)",[])?;
    c.execute(
        "INSERT INTO vpn_keys(user_id,tariff_id,server_id,panel_email,sub_id) VALUES(?,2,1,'qa_ban','qa_sub')",
        [uid],
    )?;
    c.execute(
        "INSERT INTO vpn_keys(user_id,tariff_id,expires_at) VALUES(?,2,datetime('now','-1 day'))",
        [uid],
    )?;
    c.execute(
        "UPDATE tariff_groups SET monthly_traffic_reset_enabled=1 WHERE id=1",
        [],
    )?;
    schedule(&mut c, "2026-11-30")?;
    assert!(one(&c, "SELECT * FROM rust_key_sync", [])?.is_null());
    schedule(&mut c, "2026-12-01")?;
    assert_eq!(limit(&c, 1)?, Some(5 * 1073741824));
    assert_eq!(
        one(&c, "SELECT count(*) AS n FROM rust_key_sync", [])?["n"],
        1
    );
    c.execute("UPDATE rust_key_sync SET reset_stage='apply'", [])?;
    schedule(&mut c, "2026-12-01")?;
    assert!(ban(&mut c, uid, true, &[77]).is_err());
    for _ in 0..2 {
        ban(&mut c, uid, true, &[88])?;
    }
    assert_eq!(api::owned(&c, uid, 1)?["is_banned"], 1);
    let job = one(&c, "SELECT * FROM rust_key_sync", [])?;
    assert_eq!(job["reset_stage"], "apply");
    assert_eq!(job["access_dirty"], 1);
    Ok(())
}
