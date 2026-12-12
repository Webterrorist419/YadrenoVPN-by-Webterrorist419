//! The immutable terms and the effect journal are shared by both generations of the bot.
//! A Telegram order may have no account_operations row at all.
use crate::*;
use rust_decimal::{Decimal, prelude::ToPrimitive};

const ERR: &str = "order_unavailable";

pub fn validate(v: &Value) -> Result<Value> {
    require(
        v["intent_version"] == 1
            && v["terms_version"] == 1
            && v["origin_extension_id"].is_null()
            && v["payment_type"] != "demo"
            && !s(&v["order_id"]).is_empty()
            && (v["payment_type"] == "balance"
                || payment::PROVIDERS
                    .iter()
                    .any(|(id, _)| v["payment_type"] == *id)),
        ERR,
    )?;
    let t: Value = serde_json::from_str(s(&v["tariff_json"]))?;
    match s(&v["purpose"]) {
        "key_purchase" | "key_renewal" => require(
            n(&t["id"]) > 0
                && t["id"] == v["tariff_id"]
                && n(&t["group_id"]) > 0
                && t["duration_days"].as_i64().is_some_and(|x| x >= 0)
                && (v["period_days"].is_null() || v["period_days"] == t["duration_days"]),
            ERR,
        )?,
        "balance_topup" => require(
            v["tariff_id"].is_null()
                && v["vpn_key_id"].is_null()
                && n(&v["nominal_amount_minor"]) > 0
                && n(&v["balance_deduct_minor"]) == 0,
            ERR,
        )?,
        _ => bail!(Fault(ERR)),
    }
    if !v["provider_id"].is_null() {
        require(
            v["bound_kind"] == v["payment_type"]
                && (v["provider_id"] == v["payment_type"]
                    || v["provider_id"] == "telegram"
                        && matches!(s(&v["payment_type"]), "cards" | "stars"))
                && (v["bound_purpose"].is_null() || v["bound_purpose"] == v["purpose"])
                && (v["bound_currency"].is_null() || v["bound_currency"] == v["charge_currency"]),
            ERR,
        )?;
        if let Some(bound) = v["bound_amount"].as_str() {
            require(
                bound.parse::<Decimal>()? == s(&v["charge_amount"]).parse::<Decimal>()?,
                ERR,
            )?;
        }
    }
    Ok(t)
}

pub fn minor(v: &Value) -> Result<i64> {
    let cur = s(&v["charge_currency"]);
    let d = s(&v["charge_amount"])
        .parse::<Decimal>()?
        .checked_mul(Decimal::from(10i64.pow(payment::scale(cur))))
        .ok_or(Fault(ERR))?;
    let amount = d.to_i64().ok_or(Fault(ERR))?;
    require(!cur.is_empty() && d.fract().is_zero() && amount > 0, ERR)?;
    if let Some(raw) = v["pricing_json"].as_str() {
        let q: Value = serde_json::from_str(raw)?;
        if let Some(val) = q.get("charge_minor").or_else(|| q.get("final_amount")) {
            require(
                val == amount || val.as_str().and_then(|x| x.parse::<i64>().ok()) == Some(amount),
                ERR,
            )?;
        }
    }
    Ok(amount)
}

pub fn completed(c: &Connection, id: &str, name: &str) -> Result<Option<Value>> {
    let row = one(
        c,
        "SELECT metadata_json FROM payment_effects WHERE order_id=? AND effect_name=? AND status='completed'",
        params![id, name],
    )?;
    if row.is_null() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_str(s(&row["metadata_json"]))?))
}

pub fn record(c: &Connection, id: &str, name: &str, meta: Value) -> Result<()> {
    c.execute("INSERT INTO payment_effects(order_id,effect_name,status,metadata_json,completed_at) VALUES(?,?,'completed',?,CURRENT_TIMESTAMP)
         ON CONFLICT(order_id,effect_name) DO UPDATE SET status='completed',metadata_json=excluded.metadata_json,last_error=NULL,updated_at=CURRENT_TIMESTAMP,completed_at=CURRENT_TIMESTAMP WHERE payment_effects.status<>'completed'",
         params![id,name,meta.to_string()])?;
    Ok(())
}

pub fn debited(c: &Connection, v: &Value) -> Result<bool> {
    let id = s(&v["order_id"]);
    Ok(completed(c,id,"balance_debit")?.is_some() || !one(c,
        "SELECT id FROM balance_operations WHERE user_id=? AND reference_type='order' AND reference_id=? AND delta_minor=? AND delta_minor<0 LIMIT 1",
        params![n(&v["user_id"]),id,-n(&v["balance_deduct_minor"])])?.is_null())
}

pub fn acknowledge(c: &Connection, v: &Value) -> Result<()> {
    validate(v)?;
    let id = s(&v["order_id"]);
    require(v["status"] == "pending" && !v["provider_id"].is_null(), ERR)?;
    c.execute("UPDATE payment_provider_orders SET status='succeeded',updated_at=CURRENT_TIMESTAMP WHERE order_id=?",[id])?;
    c.execute("UPDATE payments SET provider_confirmed_at=coalesce(provider_confirmed_at,CURRENT_TIMESTAMP),fulfillment_status='provider_succeeded' WHERE order_id=? AND status='pending'",[id])?;
    Ok(())
}

pub fn applied(c: &Connection, v: &Value, meta: &Value) -> Result<Option<i64>> {
    if v["purpose"] == "balance_topup" {
        return Ok(None);
    }
    let kid = meta["key_id"].as_i64().unwrap_or(n(&v["vpn_key_id"]));
    let uid = n(&v["user_id"]);
    api::owned(c, uid, kid)?;
    require(
        !one(
            c,
            "SELECT 1 AS ok FROM key_entitlements WHERE key_id=? AND order_id=?",
            params![kid, s(&v["order_id"])],
        )?
        .is_null(),
        ERR,
    )?;
    Ok(Some(kid))
}
