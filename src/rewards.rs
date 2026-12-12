//! Award referral levels in the same SQLite transaction as the confirmed order.
//! Retried panel writes set an absolute expiry, never a second delta.
use crate::*;
use rust_decimal::{Decimal, RoundingStrategy, prelude::ToPrimitive};
use std::collections::BTreeSet;

fn coupon(c: &Connection, v: &Value) -> Result<()> {
    if setting(c, "coupon_auto_enabled")? != "1" {
        return Ok(());
    }
    let source = format!("auto_payment:{}", s(&v["order_id"]));
    let uid = n(&v["user_id"]);
    if !one(
        c,
        "SELECT id FROM promo_codes WHERE source=? AND issued_to_user_id=?",
        params![source, uid],
    )?
    .is_null()
    {
        return Ok(());
    }
    let percent = setting(c, "coupon_auto_discount_percent")?
        .parse::<i64>()
        .unwrap_or(10);
    let days = setting(c, "coupon_auto_lifetime_days")?
        .parse::<i64>()
        .unwrap_or(90);
    if !(1..=100).contains(&percent) || !(1..=3650).contains(&days) {
        return Ok(());
    }
    use rand::distributions::{Alphanumeric, DistString};
    for _ in 0..16 {
        let code = Alphanumeric
            .sample_string(&mut rand::rngs::OsRng, 10)
            .to_uppercase();
        let inserted=c.execute("INSERT INTO promo_codes(type,code,discount_percent,expires_at,activation_limit,source,issued_to_user_id,snapshot_discount_percent,snapshot_lifetime_days,snapshot_generated_at)
        VALUES('coupon',?,?,datetime('now','+'||?||' days'),1,?,?,?,?,CURRENT_TIMESTAMP) ON CONFLICT(code) DO NOTHING",params![code,percent,days,source,uid,percent,days])?;
        if inserted == 1 {
            return Ok(());
        }
    }
    bail!(Fault("coupon_unavailable"))
}

fn credit(c: &Connection, uid: i64, amount: i64, currency: &str, reference: &str) -> Result<()> {
    let before =
        n(&one(c, "SELECT personal_balance FROM users WHERE id=?", [uid])?["personal_balance"]);
    let after = before.checked_add(amount).context("balance overflow")?;
    c.execute(
        "UPDATE users SET personal_balance=? WHERE id=?",
        [after, uid],
    )?;
    c.execute("INSERT INTO balance_operations(user_id,operation_type,delta_cents,delta_minor,currency,balance_before,balance_after,source,reference_type,reference_id)
        VALUES(?,'credit',?,?,?,?,?,'referral_reward','payment_referral',?)",params![uid,amount,amount,currency,before,after,reference])?;
    Ok(())
}
fn days(
    c: &Connection,
    uid: i64,
    delta: i64,
    order: &str,
    level: i64,
    reference: &str,
) -> Result<bool> {
    let key=one(c,"SELECT id,expires_at,server_id FROM vpn_keys WHERE user_id=? AND first_use_duration_ms IS NULL AND
        (expires_at>datetime('now') OR expires_at IS NULL) ORDER BY expires_at IS NULL,expires_at DESC LIMIT 1",[uid])?;
    if key["expires_at"].is_null() {
        return Ok(false);
    }
    let kid = n(&key["id"]);
    let deadline = one(
        c,
        "SELECT datetime(expires_at,'+'||?||' days') AS expires_at FROM vpn_keys WHERE id=?",
        [delta, kid],
    )?;
    let Some(next) = deadline["expires_at"].as_str() else {
        return Ok(false);
    };
    c.execute(
        "UPDATE vpn_keys SET expires_at=? WHERE id=?",
        params![next, kid],
    )?;
    c.execute("INSERT INTO key_operation_log(vpn_key_id,user_id,operation_type,delta_days,source,reference_type,reference_id,expires_before,expires_after)
        VALUES(?,?,'add_days',?,'referral_reward','payment_referral',?,?,?)",params![kid,uid,delta,reference,s(&key["expires_at"]),next])?;
    if !key["server_id"].is_null() {
        c.execute(
            "INSERT INTO payment_effects(order_id,effect_name,metadata_json) VALUES(?,?,?)",
            params![
                order,
                format!("referral_panel_{level}"),
                json!({"user_id":uid,"key_id":kid}).to_string()
            ],
        )?;
    }
    Ok(true)
}
pub fn apply(c: &Connection, v: &Value) -> Result<()> {
    let amount = n(&v["payable_amount_minor"]);
    if amount <= 0 || matches!(s(&v["payment_type"]), "trial" | "promo_free" | "demo") {
        return Ok(());
    }
    coupon(c, v)?;
    if v["payment_type"] == "balance" || setting(c, "referral_enabled")? != "1" {
        return Ok(());
    }
    let order = s(&v["order_id"]);
    let currency = s(&v["base_currency"]);
    let balance = setting(c, "referral_reward_type")? == "balance";
    let payer = n(&v["user_id"]);
    let mut current = payer;
    let mut seen = BTreeSet::from([payer]);
    for level in 1..=3 {
        let existing = one(
            c,
            "SELECT referrer_id FROM payment_referral_effects WHERE order_id=? AND level=?",
            params![order, level],
        )?;
        if !existing.is_null() {
            current = n(&existing["referrer_id"]);
            if !seen.insert(current) {
                break;
            }
            continue;
        }
        let r=one(c,"SELECT r.id,cast(coalesce(r.referral_coefficient,1.0) AS TEXT) AS coefficient,l.percent
            FROM users u JOIN users r ON u.referred_by=r.id AND r.merged_into_user_id IS NULL AND r.deletion_pending=0
            LEFT JOIN referral_levels l ON l.level_number=? AND l.enabled=1 WHERE u.id=?",[level,current])?;
        current = n(&r["id"]);
        if current < 1 || !seen.insert(current) {
            break;
        }
        let Some(percent) = r["percent"].as_i64() else {
            continue;
        };
        let factor = s(&r["coefficient"]).parse::<Decimal>().unwrap_or_default();
        let base = if balance {
            amount
        } else {
            n(&v["period_days"])
        };
        let value = Decimal::from(base)
            .checked_mul(Decimal::new(percent, 2))
            .and_then(|a| a.checked_mul(factor))
            .context("reward overflow")?
            .max(Decimal::ZERO);
        let reference = format!("{order}:{level}");
        let (mut money, mut count) = (0, 0);
        if balance {
            money = value
                .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
                .to_i64()
                .context("reward overflow")?;
            if money > 0 {
                credit(c, current, money, currency, &reference)?;
            }
        } else {
            let delta = value.ceil().to_i64().context("reward overflow")?;
            if delta > 0 && days(c, current, delta, order, level, &reference)? {
                count = delta;
            }
        }
        c.execute("INSERT INTO payment_referral_effects(order_id,level,referrer_id,payer_id,reward_cents,reward_minor,reward_currency,reward_days) VALUES(?,?,?,?,?,?,?,?)",
            params![order,level,current,payer,money,money,currency,count])?;
        c.execute("INSERT INTO referral_stats(referrer_id,referral_id,level,total_payments_count,total_reward_cents,total_reward_minor,reward_currency,total_reward_days)
            VALUES(?,?,?,1,?,?,?,?) ON CONFLICT(referrer_id,referral_id,level) DO UPDATE SET total_payments_count=total_payments_count+1,
            total_reward_cents=total_reward_cents+excluded.total_reward_cents,total_reward_minor=total_reward_minor+excluded.total_reward_minor,
            reward_currency=excluded.reward_currency,total_reward_days=total_reward_days+excluded.total_reward_days",params![current,payer,level,money,money,currency,count])?;
    }
    Ok(())
}
pub async fn reconcile(app: &App) -> Result<()> {
    let effects=db::run(&app.db,|c|rows(c,"SELECT order_id,effect_name,json_extract(metadata_json,'$.user_id') AS uid,json_extract(metadata_json,'$.key_id') AS kid
        FROM payment_effects WHERE effect_name GLOB 'referral_panel_[123]' AND status!='completed' AND (status='started' OR updated_at<datetime('now','-2 minutes')) ORDER BY updated_at LIMIT 32",[])).await?;
    for row in effects {
        let (uid, kid) = (n(&row["uid"]), n(&row["kid"]));
        let _lock = keys::lock(uid).lock().await;
        let key = db::run(&app.db, move |c| {
            one(
                c,
                "SELECT k.*,(SELECT is_banned FROM users WHERE id=k.user_id) AS is_banned,(SELECT carried FROM rust_traffic_offsets o WHERE o.key_id=k.id AND o.sub_id=k.sub_id) AS carried,unixepoch(expires_at) AS deadline FROM vpn_keys k WHERE user_id=? AND id=?",
                [uid, kid],
            )
        })
        .await?;
        let done = if key.is_null() || n(&key["server_id"]) == 0 || n(&key["deadline"]) <= now() {
            true
        } else if let Ok(p) = keys::connect(app, &key).await {
            p.renew(&key).await.is_ok()
        } else {
            false
        };
        db::run(&app.db,move|c|{
            c.execute("UPDATE payment_effects SET status=CASE WHEN ? THEN 'completed' ELSE 'failed' END,attempts=attempts+1,
                updated_at=CURRENT_TIMESTAMP,completed_at=CASE WHEN ? THEN CURRENT_TIMESTAMP END WHERE order_id=? AND effect_name=?",
                params![done,done,s(&row["order_id"]),s(&row["effect_name"])])?;
            Ok(())
        }).await?;
    }
    Ok(())
}
#[test]
fn exactly_once() -> Result<()> {
    let c = db::open(Path::new(":memory:"), "ru")?;
    let sponsor = db::user(&c, &json!({"id":101}), "")?;
    let child = db::user(&c, &json!({"id":102}), "")?;
    c.execute(
        "UPDATE users SET referred_by=? WHERE id=?",
        [sponsor, child],
    )?;
    set(&c, "referral_enabled", "1")?;
    set(&c, "coupon_auto_enabled", "1")?;
    set(&c, "referral_reward_type", "balance")?;
    for order in ["a", "b"] {
        c.execute("INSERT INTO payments(order_id,user_id,period_days,purpose,status,payment_type,base_currency,payable_amount_minor)
            VALUES(?,?,31,'key_purchase','paid','stripe','USD',1005)",params![order,child])?;
        let v = one(&c, "SELECT * FROM payments WHERE order_id=?", [order])?;
        apply(&c, &v)?;
        apply(&c, &v)?;
        if order == "a" {
            set(&c, "referral_reward_type", "days")?;
            c.execute("INSERT INTO vpn_keys(user_id,tariff_id,expires_at) VALUES(?,1,datetime('now','+1 day'))",[sponsor])?;
        }
    }
    assert_eq!(
        one(
            &c,
            "SELECT personal_balance FROM users WHERE id=?",
            [sponsor]
        )?["personal_balance"],
        101
    );
    assert_eq!(
        one(
            &c,
            "SELECT total_reward_days,total_payments_count FROM referral_stats",
            []
        )?,
        json!({"total_reward_days":4,"total_payments_count":2})
    );
    assert_eq!(
        one(
            &c,
            "SELECT count(*) AS coupons FROM promo_codes WHERE issued_to_user_id=?",
            [child]
        )?["coupons"],
        2
    );
    db::check(&c)
}
