//! Two separate deadlines for panel removal and permanent key retirement.
use crate::*;
use panel::Panel;
const INACTIVE: &str = "k.first_use_duration_ms IS NULL AND (datetime(k.expires_at)<=CURRENT_TIMESTAMP OR (k.traffic_limit>0 AND k.traffic_used>=k.traffic_limit))";
const FREE:&str="u.deletion_pending=0 AND u.merged_into_user_id IS NULL
 AND NOT EXISTS(SELECT 1 FROM payments p WHERE p.vpn_key_id=k.id AND (p.status='pending' OR (p.status='paid' AND p.fulfillment_status='pending')))
 AND NOT EXISTS(SELECT 1 FROM panel_identity_renames r WHERE r.key_id=k.id AND r.state!='done')
 AND NOT EXISTS(SELECT 1 FROM rust_key_sync r WHERE r.key_id=k.id AND (r.reset_stage!='' OR r.access_dirty=1))
 AND NOT EXISTS(SELECT 1 FROM account_operations a WHERE a.user_id=k.user_id AND a.kind LIKE 'key.%' AND a.result_json IS NULL AND json_extract(a.request_json,'$.inputs.key_id')=k.id)
 AND NOT EXISTS(SELECT 1 FROM vpn_keys other WHERE other.id<>k.id AND other.server_id=k.server_id AND (other.panel_email=k.panel_email OR other.sub_id=k.sub_id))";
pub fn available(c: &Connection, kid: i64) -> Result<bool> {
    Ok(!one(
        c,
        &format!(
            "SELECT k.id FROM vpn_keys k JOIN users u ON u.id=k.user_id WHERE k.id=? AND {FREE}"
        ),
        [kid],
    )?
    .is_null())
}
fn delays(c: &Connection) -> Result<(i64, i64, bool)> {
    let retention = setting(c, "expired_key_retention_days")?.parse::<i64>()?;
    require(retention > 0, "invalid_request")?;
    let early = setting(c, "expired_key_panel_cleanup_delay_days")?
        .parse::<i64>()
        .ok()
        .filter(|x| *x >= 0)
        .unwrap_or(retention);
    Ok((
        early.min(retention),
        retention,
        setting(c, "expired_key_deletion_notifications_enabled")? == "1",
    ))
}
fn pick(c: &Connection, kid: i64) -> Result<Value> {
    let (early, days, notify) = delays(c)?;
    let mut k=one(c,&format!("SELECT k.*,u.telegram_id,u.is_bot_blocked,coalesce(k.inactive_event_token,k.expires_at) AS episode,
        datetime(coalesce(k.inactive_since,k.expires_at))<=datetime('now','-'||?||' days') AS due
        FROM vpn_keys k JOIN users u ON u.id=k.user_id WHERE k.id=? AND {INACTIVE} AND {FREE}
        AND datetime(coalesce(k.inactive_since,k.expires_at))<=datetime('now','-'||?||' days')"),[days,kid,early])?;
    if !k.is_null() {
        k["days"] = json!(days);
        k["notice"] = json!(notify);
    }
    Ok(k)
}
pub fn log(c: &Connection, kid: i64, event: &str, id: &str, data: &Value) -> Result<()> {
    if c.execute("INSERT OR IGNORE INTO key_lifecycle_event_log(vpn_key_id,event_name,event_token,metadata_json) VALUES(?,?,?,?)",params![kid,event,id,data.to_string()])?==1{
        let source=c.last_insert_rowid().to_string();
        let name=event.replacen('_',".",1);
        let payload=json!({"event":name,"key_id":kid,"source_id":source,"data":data});
        c.execute("INSERT OR IGNORE INTO core_events(event_id,event_name,source_id,occurred_at,payload) VALUES(?,?,?,CURRENT_TIMESTAMP,?)",params![token(24),name,source,payload.to_string()])?;
    }
    Ok(())
}
fn expired_events(c: &mut Connection) -> Result<()> {
    let tx = c.transaction()?;
    let sql=format!("SELECT k.id,k.user_id,k.tariff_id,k.server_id,k.expires_at,coalesce(k.inactive_event_token,k.expires_at) AS episode FROM vpn_keys k
        WHERE {INACTIVE} AND coalesce(k.inactive_event_token,k.expires_at) IS NOT NULL AND NOT EXISTS(
        SELECT 1 FROM key_lifecycle_event_log e WHERE e.vpn_key_id=k.id AND e.event_name='key_expired' AND e.event_token=coalesce(k.inactive_event_token,k.expires_at)) LIMIT 512");
    for k in rows(&tx, &sql, [])? {
        let kid = n(&k["id"]);
        tx.execute("UPDATE vpn_keys SET inactive_since=coalesce(inactive_since,expires_at),inactive_event_token=coalesce(inactive_event_token,expires_at) WHERE id=?",[kid])?;
        log(&tx, kid, "key_expired", s(&k["episode"]), &k)?;
    }
    tx.commit()?;
    Ok(())
}
pub fn forget(c: &Connection, uid: i64, kid: i64) -> Result<()> {
    c.execute(
        "UPDATE payments SET vpn_key_id=NULL WHERE vpn_key_id=? AND user_id=?",
        [kid, uid],
    )?;
    c.execute("DELETE FROM notification_log WHERE vpn_key_id=?", [kid])?;
    require(
        c.execute("DELETE FROM vpn_keys WHERE user_id=? AND id=?", [uid, kid])? == 1,
        "subscription_not_found",
    )
}
fn unchanged(before: &Value, after: &Value) -> bool {
    !after.is_null()
        && [
            "id",
            "user_id",
            "server_id",
            "panel_email",
            "sub_id",
            "episode",
            "expires_at",
            "traffic_limit",
            "traffic_used",
            "due",
        ]
        .iter()
        .all(|f| before[*f] == after[*f])
}
async fn retire(app: &App, uid: i64, kid: i64) -> Result<Value> {
    let _guard = keys::lock(uid).lock().await;
    let key = db::run(&app.db, move |c| pick(c, kid)).await?;
    if key.is_null() || key["user_id"] != uid {
        return Ok(Value::Null);
    }
    if n(&key["server_id"]) > 0 {
        let panel = keys::connect(app, &key).await?;
        let (email, sub) = (s(&key["panel_email"]), s(&key["sub_id"]));
        let client = panel.record(email).await?;
        if !client.is_null() {
            let row = Panel::client(&client);
            require(
                row["email"] == email && !sub.is_empty() && row["subId"] == sub,
                "panel_identity_changed",
            )?;
            let expired = (1..=now() * 1000).contains(&n(&row["expiryTime"]));
            if !expired {
                let stats = panel
                    .call(
                        "GET",
                        &format!("/panel/api/clients/traffic/{}", panel::encode(email)),
                        Value::Null,
                    )
                    .await?;
                require(
                    stats["email"] == email
                        && (s(&stats["subId"]).is_empty() || stats["subId"] == sub)
                        && n(&row["totalGB"]) > 0
                        && n(&stats["up"]).saturating_add(n(&stats["down"])) >= n(&row["totalGB"]),
                    "action_unavailable",
                )?;
            }
            let check = db::run(&app.db, move |c| pick(c, kid)).await?;
            require(unchanged(&key, &check), "operation_pending")?;
            panel.remove(email, sub).await?;
        }
    }
    db::run(&app.db, move |c| {
        let tx = c.transaction()?;
        let fresh = pick(&tx, kid)?;
        if !unchanged(&key, &fresh) || fresh["due"] != 1 {
            return Ok(Value::Null);
        }
        forget(&tx, uid, kid)?;
        tx.commit()?;
        Ok(fresh)
    })
    .await
}
pub async fn cleanup(app: &App) -> Result<()> {
    db::run(&app.db, expired_events).await?;
    if db::run(&app.db, coupons::discover).await.is_err() {
        tracing::warn!("coupon discovery deferred");
    }
    let mut cursor = 0;
    let mut notices = std::collections::BTreeMap::<i64, Vec<Value>>::new();
    loop {
        let items=db::run(&app.db,move|c|{
            let (early,days,_)=delays(c)?;
            rows(c,&format!("SELECT k.id,k.user_id FROM vpn_keys k JOIN users u ON u.id=k.user_id WHERE k.id>? AND {INACTIVE} AND {FREE}
                AND datetime(coalesce(k.inactive_since,k.expires_at))<=datetime('now','-'||CASE WHEN k.server_id IS NULL THEN ? ELSE ? END||' days') ORDER BY k.id LIMIT 64"),[cursor,days,early])
        }).await?;
        if items.is_empty() {
            break;
        }
        for item in items {
            cursor = n(&item["id"]);
            let uid = n(&item["user_id"]);
            match retire(app, uid, cursor).await {
                Ok(k)
                    if k["notice"] == true
                        && k["is_bot_blocked"] == 0
                        && n(&k["telegram_id"]) > 0 =>
                {
                    notices.entry(uid).or_default().push(k)
                }
                Err(_) => tracing::warn!(key_id = cursor, "key retirement deferred"),
                _ => {}
            }
        }
    }
    for (uid, items) in notices {
        for batch in items.chunks(15) {
            let text = batch
                .iter()
                .map(|k| format!("• #{} {}", k["id"], html(s(&k["custom_name"]))))
                .collect::<Vec<_>>()
                .join("\n");
            let ctx = json!({"retention_days":batch[0]["days"],"deleted_keys":text,"deleted_key_count":batch.len()});
            if let Ok(view) = telegram::render(app, uid, "expired_keys_deleted", ctx).await {
                let _ = telegram::deliver(app, n(&batch[0]["telegram_id"]), 0, view).await;
            }
        }
    }
    Ok(())
}
/// A paid extension may arrive after the old client was retired, but before final deletion.
pub async fn provision(app: &App, k: &Value) -> Result<()> {
    let panel = keys::connect(app, k).await?;
    let email = s(&k["panel_email"]);
    let sub = s(&k["sub_id"]);
    let kid = n(&k["id"]);
    let uid = n(&k["user_id"]);
    let (tg, hwid) = db::run(&app.db, move |c| {
        Ok((
            n(&one(c, "SELECT telegram_id FROM users WHERE id=?", [uid])?["telegram_id"]),
            setting(c, "device_limit_mode")? == "hwid",
        ))
    })
    .await?;
    let mut key = k.clone();
    key["hwid"] = json!(hwid);
    if panel.record(email).await?.is_null() {
        let limit = n(&k["traffic_limit"]);
        let used = n(&k["traffic_used"]);
        require(
            !email.is_empty()
                && !sub.is_empty()
                && k["is_banned"] != 1
                && (limit == 0 || limit > used)
                && k["deadline"].as_i64().is_none_or(|v| v > now()),
            "action_unavailable",
        )?;
        key["traffic_limit_override"] = json!(if limit == 0 { 0 } else { limit - used });
        db::run(&app.db,move|c|{
            require(c.execute("INSERT OR REPLACE INTO rust_traffic_offsets(key_id,sub_id,carried) SELECT id,sub_id,coalesce(traffic_used,0) FROM vpn_keys WHERE id=? AND user_id=?",[kid,uid])?==1,"subscription_not_found")
        }).await?;
        panel.add(email, sub, &key, tg, hwid).await?;
        key["carried"] = json!(used);
    }
    panel.renew(&key).await?;
    panel.sync(email, sub).await
}
#[test]
fn guarded_retention() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let uid = db::user(&c, &Value::Null, "")?;
    for days in [8, 31, 42, 45] {
        c.execute("INSERT INTO vpn_keys(user_id,tariff_id,expires_at) VALUES(?,1,datetime('now','-'||?||' days'))",[uid,days])?;
    }
    c.execute(
        "UPDATE vpn_keys SET first_use_duration_ms=3600000,expires_at=NULL WHERE id=3",
        [],
    )?;
    c.execute("INSERT INTO payments(user_id,order_id,vpn_key_id,status,purpose,payment_type) VALUES(?,'qa-order',4,'pending','key_renewal','stars')",[uid])?;
    expired_events(&mut c)?;
    expired_events(&mut c)?;
    assert_eq!(
        one(
            &c,
            "SELECT count(*) n FROM core_events WHERE event_name='key.expired'",
            []
        )?["n"],
        3
    );
    assert_eq!(pick(&c, 1)?["due"], 0);
    assert_eq!(pick(&c, 2)?["due"], 1);
    assert!(pick(&c, 3)?.is_null() && pick(&c, 4)?.is_null());
    let k = pick(&c, 2)?;
    c.execute(
        "UPDATE vpn_keys SET expires_at=datetime('now','+1 day') WHERE id=2",
        [],
    )?;
    assert!(!unchanged(&k, &pick(&c, 2)?));
    set(&c, "expired_key_panel_cleanup_delay_days", "off")?;
    assert!(pick(&c, 1)?.is_null());
    Ok(())
}
