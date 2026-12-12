//! Win-back coupons use the timestamp of the last expired key as the episode id.
//! Discover episodes before retirement, so the final key may be removed safely.
use crate::*;

pub fn toggle(c: &Connection, on: bool) -> Result<()> {
    set(c, "coupon_lapsed_enabled", if on { "1" } else { "0" })?;
    if on {
        c.execute("INSERT INTO settings(key,value) VALUES('coupon_lapsed_enabled_since',CURRENT_TIMESTAMP) ON CONFLICT(key) DO UPDATE SET value=CURRENT_TIMESTAMP",[])?;
    } else {
        set(c, "coupon_lapsed_enabled_since", "")?;
        c.execute("UPDATE promo_codes SET is_active=0 WHERE usage_count=0 AND id IN(SELECT coupon_id FROM lapsed_coupon_deliveries WHERE status='pending')",[])?;
        c.execute("UPDATE lapsed_coupon_deliveries SET status='canceled',last_error='disabled',updated_at=CURRENT_TIMESTAMP WHERE status='pending'",[])?;
    }
    Ok(())
}

pub fn discover(c: &mut Connection) -> Result<()> {
    if setting(c, "coupon_lapsed_enabled")? != "1" {
        return Ok(());
    }
    let tx = c.transaction()?;
    if setting(&tx, "coupon_lapsed_enabled_since")?.is_empty() {
        toggle(&tx, true)?
    }
    tx.execute("INSERT OR IGNORE INTO lapsed_coupon_deliveries(user_id,lapse_token,lapsed_at)
        SELECT u.id,MAX(datetime(k.expires_at)),MAX(datetime(k.expires_at)) FROM users u JOIN vpn_keys k ON k.user_id=u.id
        WHERE u.is_banned=0 AND u.is_bot_blocked=0 AND u.deletion_pending=0 AND u.telegram_id>0 AND u.merged_into_user_id IS NULL
        GROUP BY u.id HAVING MAX(datetime(k.expires_at))>=datetime(?) AND SUM(CASE WHEN datetime(k.expires_at) IS NULL OR datetime(k.expires_at)>CURRENT_TIMESTAMP OR k.first_use_duration_ms IS NOT NULL THEN 1 ELSE 0 END)=0",
        [setting(&tx,"coupon_lapsed_enabled_since")?])?;
    tx.execute("UPDATE lapsed_coupon_deliveries AS d SET status='canceled',last_error='ineligible',updated_at=CURRENT_TIMESTAMP
        WHERE d.status='pending' AND (EXISTS(SELECT 1 FROM vpn_keys k WHERE k.user_id=d.user_id AND (datetime(k.expires_at) IS NULL OR datetime(k.expires_at)>datetime(d.lapsed_at) OR k.first_use_duration_ms IS NOT NULL))
            OR EXISTS(SELECT 1 FROM users u WHERE u.id=d.user_id AND (u.is_banned OR u.is_bot_blocked OR u.deletion_pending OR u.merged_into_user_id IS NOT NULL)))",[])?;
    tx.execute("UPDATE promo_codes SET is_active=0 WHERE usage_count=0 AND is_active=1 AND id IN(SELECT coupon_id FROM lapsed_coupon_deliveries WHERE status IN ('failed','canceled'))",[])?;
    tx.commit()?;
    Ok(())
}
fn due(c: &Connection) -> Result<Vec<Value>> {
    if setting(c, "coupon_lapsed_enabled")? != "1" {
        return Ok(vec![]);
    }
    let delay = setting(c, "coupon_lapsed_delay_days")?
        .parse::<i64>()
        .unwrap_or(7)
        .clamp(0, 3650);
    rows(c,"SELECT d.id,d.user_id,u.telegram_id FROM lapsed_coupon_deliveries d JOIN users u ON d.user_id=u.id
        WHERE d.status='pending' AND u.is_banned=0 AND u.is_bot_blocked=0 AND u.deletion_pending=0 AND u.telegram_id>0
        AND datetime(d.lapsed_at)<=datetime('now','-'||?||' days') AND (d.attempts=0 OR d.updated_at<datetime('now','-15 minutes'))
        ORDER BY d.lapsed_at,d.id LIMIT 50",[delay])
}
fn prepare(c: &mut Connection, uid: i64, id: i64) -> Result<Value> {
    use rand::distributions::{Alphanumeric, DistString};
    let tx = c.transaction()?;
    let item=one(&tx,"SELECT coupon_id FROM lapsed_coupon_deliveries d WHERE d.status='pending' AND d.id=? AND d.user_id=?
        AND NOT EXISTS(SELECT 1 FROM vpn_keys k WHERE k.user_id=d.user_id AND (datetime(k.expires_at) IS NULL OR datetime(k.expires_at)>datetime(d.lapsed_at) OR k.first_use_duration_ms IS NOT NULL))",[id,uid])?;
    if item.is_null() || setting(&tx, "coupon_lapsed_enabled")? != "1" {
        return Ok(Value::Null);
    }
    if item["coupon_id"].is_null() {
        let pct = setting(&tx, "coupon_lapsed_discount_percent")?
            .parse::<i64>()
            .unwrap_or(10);
        let days = setting(&tx, "coupon_lapsed_lifetime_days")?
            .parse::<i64>()
            .unwrap_or(30);
        require(
            (1..=100).contains(&pct) && (1..=3650).contains(&days),
            "invalid_request",
        )?;
        let code = Alphanumeric
            .sample_string(&mut rand::rngs::OsRng, 10)
            .to_uppercase();
        tx.execute("INSERT INTO promo_codes(type,code,discount_percent,expires_at,activation_limit,source,issued_to_user_id,snapshot_discount_percent,snapshot_lifetime_days,snapshot_generated_at)
            VALUES('coupon',?,?,datetime('now','+'||?||' days'),1,?,?,?,?,CURRENT_TIMESTAMP)",params![code,pct,days,format!("auto_lapsed:{id}"),uid,pct,days])?;
        tx.execute(
            "UPDATE lapsed_coupon_deliveries SET coupon_id=? WHERE id=?",
            [tx.last_insert_rowid(), id],
        )?;
    }
    let coupon = one(
        &tx,
        "SELECT p.code,p.discount_percent,p.expires_at FROM lapsed_coupon_deliveries d JOIN promo_codes p ON p.id=d.coupon_id WHERE d.id=? AND p.issued_to_user_id=? AND p.is_active=1 AND p.usage_count=0 AND datetime(p.expires_at)>CURRENT_TIMESTAMP",
        [id, uid],
    )?;
    tx.execute("UPDATE lapsed_coupon_deliveries SET status=CASE WHEN ? THEN 'failed' ELSE 'pending' END,attempts=attempts+1,updated_at=CURRENT_TIMESTAMP WHERE id=?",params![coupon.is_null(),id])?;
    tx.commit()?;
    Ok(coupon)
}

pub async fn send(app: &App) -> Result<()> {
    let batch = db::run(&app.db, |c| due(c)).await?;
    for row in batch {
        let (uid, id, chat) = (n(&row["user_id"]), n(&row["id"]), n(&row["telegram_id"]));
        let _guard = keys::lock(uid).lock().await;
        let coupon = db::run(&app.db, move |c| prepare(c, uid, id)).await?;
        if coupon.is_null() {
            continue;
        }
        let result = telegram::render(app, uid, "lapsed_key_coupon", json!({"promo":coupon})).await;
        let ok = if let Ok(page) = result {
            telegram::deliver(app, chat, 0, page).await.is_ok()
        } else {
            false
        };
        db::run(&app.db,move|c|{
            c.execute("UPDATE lapsed_coupon_deliveries SET status=CASE WHEN ?1 THEN 'sent' WHEN attempts>=5 THEN 'failed' ELSE 'pending' END,
                 sent_at=CASE WHEN ?1 THEN CURRENT_TIMESTAMP ELSE NULL END,last_error=CASE WHEN ?1 THEN NULL ELSE 'delivery_failed' END,updated_at=CURRENT_TIMESTAMP WHERE id=?2 AND status='pending'",params![ok,id])?;
            Ok(())
        }).await?;
        tokio::time::sleep(std::time::Duration::from_millis(55)).await;
    }
    Ok(())
}

#[test]
fn one_coupon_per_lapse() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let uid = db::user(&c, &Value::Null, "")?;
    c.execute("UPDATE users SET telegram_id=45", [])?;
    toggle(&c, true)?;
    set(&c, "coupon_lapsed_enabled_since", "2020-01-01")?;
    set(&c, "coupon_lapsed_delay_days", "1")?;
    c.execute(
        "INSERT INTO vpn_keys(user_id,tariff_id,expires_at) VALUES(?,1,datetime('now','-8 days'))",
        [uid],
    )?;
    discover(&mut c)?;
    discover(&mut c)?;
    assert_eq!(due(&c)?.len(), 1);
    let code = prepare(&mut c, uid, 1)?;
    assert!(code["code"].is_string());
    assert_eq!(code, prepare(&mut c, uid, 1)?);
    c.execute("UPDATE vpn_keys SET expires_at=NULL", [])?;
    discover(&mut c)?;
    assert!(prepare(&mut c, uid, 1)?.is_null());
    assert_eq!(
        one(&c, "SELECT is_active FROM promo_codes", [])?["is_active"],
        0
    );
    Ok(())
}
