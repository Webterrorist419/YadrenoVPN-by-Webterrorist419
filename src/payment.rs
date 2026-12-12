use crate::*;
use rust_decimal::{Decimal, prelude::ToPrimitive};
use std::str::FromStr;
const UNAVAILABLE: &str = "payment_method_unavailable";
pub const PROVIDERS: &[(&str, &str)] = &[
    ("stars", ""),
    ("cards", "cards_provider_token cards_currency"),
    ("crypto", "crypto_item_url crypto_secret_key"),
    ("yookassa_qr", "yookassa_shop_id yookassa_secret_key"),
    ("cryptobot", "cryptobot_api_token"),
    ("wata", "wata_jwt_token"),
    ("platega", "platega_merchant_id platega_secret"),
    ("stripe", "stripe_secret_key"),
    (
        "paypal",
        "paypal_client_id paypal_client_secret paypal_environment",
    ),
    ("cardlink", "cardlink_shop_id cardlink_api_token"),
    (
        "paytabs",
        "paytabs_profile_id paytabs_region paytabs_server_key",
    ),
    (
        "myfatoorah",
        "myfatoorah_api_token myfatoorah_currency myfatoorah_region",
    ),
    (
        "nowpayments",
        "nowpayments_api_key nowpayments_email nowpayments_password",
    ),
    ("demo", ""),
];
pub fn methods(c: &Connection, site: bool, topup: bool) -> Result<Vec<Value>> {
    let mut list = vec![];
    for &(id, fields) in PROVIDERS {
        let telegram = matches!(id, "stars" | "cards");
        if (site && telegram) || (id == "demo" && topup) {
            continue;
        }
        let flag = if id == "demo" {
            "demo_payment_enabled".to_owned()
        } else {
            format!("{id}_enabled")
        };
        if setting(c, &flag)? != "1" {
            continue;
        }
        if fields
            .split_whitespace()
            .any(|k| setting(c, k).unwrap_or_default().trim().is_empty())
        {
            continue;
        }
        list.push(json!({"id":id,"presentation":if telegram{"telegram_invoice"}else if id=="demo"{"placeholder"}else{"link"}}))
    }
    if !topup && api::balance_enabled(c)? {
        list.push(json!({"id":"balance","presentation":"balance"}));
    }
    Ok(list)
}
pub fn scale(currency: &str) -> u32 {
    match currency {
        "XTR" => 0,
        "BHD" | "KWD" | "OMR" | "JOD" => 3,
        _ => 2,
    }
}
pub fn amount(minor: i64, currency: &str) -> String {
    Decimal::new(minor, scale(currency)).to_string()
}
pub fn parse_amount(input: &str, cur: &str) -> Option<i64> {
    let value = input.trim().replace(',', ".");
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let d = value
        .parse::<Decimal>()
        .ok()?
        .checked_mul(Decimal::from(10i64.pow(scale(cur))))?;
    if !d.fract().is_zero() {
        return None;
    }
    d.to_i64().filter(|x| *x > 0)
}
fn convert(c: &Connection, minor: i64, from: &str, to: &str) -> Result<i64> {
    if from == to {
        return Ok(minor);
    }
    let row = one(
        c,
        "SELECT units_per_base FROM currency_rates WHERE base_currency=? AND target_currency=?",
        [from, to],
    )?;
    let rate =
        Decimal::from_str(s(&row["units_per_base"])).map_err(|_| Fault("quote_unavailable"))?;
    require(rate > Decimal::ZERO, "quote_unavailable")?;
    let converted = Decimal::new(minor, scale(from))
        .checked_mul(rate)
        .and_then(|v| v.checked_mul(Decimal::from(10i64.pow(scale(to)))))
        .and_then(|v| v.ceil().to_i64());
    Ok(converted.ok_or(Fault("quote_unavailable"))?)
}
fn active_promo(c: &Connection, uid: i64) -> Result<Value> {
    one(
        c,
        "SELECT p.id,p.code,p.discount_percent FROM promo_codes p JOIN users u ON u.active_promo_code_id=p.id WHERE u.id=?1 AND p.is_active=1 AND (p.issued_to_user_id IS NULL OR p.issued_to_user_id=?1) AND (p.expires_at IS NULL OR datetime(p.expires_at)>CURRENT_TIMESTAMP) AND (p.activation_limit IS NULL OR p.usage_count+(SELECT count(*) FROM promo_redemptions r WHERE r.status='reserved' AND r.promo_code_id=p.id)<p.activation_limit) AND NOT EXISTS(SELECT 1 FROM promo_redemptions r WHERE r.promo_code_id=p.id AND r.user_id=?1 AND r.status IN ('reserved','applied'))",
        [uid],
    )
}
pub fn discounted(minor: i64, percent: i64) -> Result<i64> {
    require(
        (0..=100).contains(&percent) && (0..=i64::MAX / 100 - 1).contains(&minor),
        "quote_unavailable",
    )?;
    Ok((minor * (100 - percent) + 50) / 100)
}
pub fn discount(c: &Connection, uid: i64) -> Result<i64> {
    Ok(n(&active_promo(c, uid)?["discount_percent"]))
}
fn price(c: &Connection, uid: i64, body: &Value, source: &str) -> Result<Value> {
    let method = s(&body["payment_type"]);
    let purpose = s(&body["purpose"]);
    let topup = purpose == "balance_topup";
    let key = n(&body["key_id"]);
    let tid = n(&body["tariff_id"]);
    let mut tariff = Value::Null;
    let base = setting(c, "base_currency")?;
    let mut promo = Value::Null;
    let mut nominal = n(&body["nominal_amount_minor"]);
    require(
        methods(c, source == "site", topup)?
            .iter()
            .any(|m| m["id"] == method),
        UNAVAILABLE,
    )?;
    if topup {
        require(
            api::balance_enabled(c)?
                && nominal > 0
                && tid == 0
                && key == 0
                && body["use_balance"] != true,
            "invalid_request",
        )?;
    } else {
        require(
            matches!(purpose, "key_purchase" | "key_renewal")
                && body["nominal_amount_minor"].is_null()
                && tid > 0,
            "invalid_request",
        )?;
        tariff = one(
            c,
            "SELECT * FROM tariffs WHERE id=? AND is_active=1 AND is_visible=1 AND is_deleted=0 AND system_type IS NULL",
            [tid],
        )?;
        require(!tariff.is_null(), "tariff_unavailable")?;
        if purpose == "key_renewal" {
            let k = api::owned(c, uid, key)?;
            require(
                k["group_id"] == tariff["group_id"]
                    && k["first_use_duration_ms"].is_null()
                    && tariff["activation_mode"] != "first_use"
                    && tariff["duration_unit"] != "hour"
                    && api::summary(c, uid, key)?["actions"]["key.renew.start"]["allowed"] == true,
                "action_unavailable",
            )?;
        } else {
            require(
                key == 0 && !api::servers(c, n(&tariff["group_id"]))?.is_empty(),
                "server_unavailable",
            )?;
        }
        nominal = n(&tariff["price_minor"]);
        promo = active_promo(c, uid)?;
    }
    let due = discounted(nominal, n(&promo["discount_percent"]))?;
    let use_balance = method == "balance" || body["use_balance"] == true;
    let balance = if use_balance {
        require(!topup && api::balance_enabled(c)?, UNAVAILABLE)?;
        n(&one(c, "SELECT personal_balance FROM users WHERE id=?", [uid])?["personal_balance"])
            .max(0)
            .min(due)
    } else {
        0
    };
    require(
        method != "balance" || balance == due,
        "balance_insufficient",
    )?;
    let charge_currency = match method {
        "balance" | "demo" | "cryptobot" => base.clone(),
        "cards" => setting(c, "cards_currency")?,
        "stars" => "XTR".into(),
        "crypto" => "USDT".into(),
        "stripe" | "paypal" | "paytabs" | "nowpayments" => "USD".into(),
        "myfatoorah" => setting(c, "myfatoorah_currency")?,
        _ => "RUB".into(),
    };
    let payable = if method == "balance" {
        due
    } else {
        due - balance
    };
    let charge = convert(c, payable, &base, &charge_currency)?;
    let v = json!({"version":1,"purpose":purpose,"key_id":(key>0).then_some(key),"tariff_id":(tid>0).then_some(tid),"payment_type":method,"base_currency":base,"nominal_amount_minor":nominal,"payable_amount_minor":payable,"balance_deduct_minor":balance,"charge_minor":charge,"charge_currency":charge_currency,"duration_days":tariff["duration_days"],"traffic_limit_gb":tariff["traffic_limit_gb"],"max_ips":tariff["max_ips"]});
    Ok(json!({"public":v,"tariff":tariff,"promo":promo}))
}
pub fn quote(c: &Connection, uid: i64, body: Value, source: &str) -> Result<Value> {
    let mut q = price(c, uid, &body, source)?;
    let id = token(24);
    let expiry = now() + 900;
    c.execute("INSERT INTO payment_offers(id,user_id,payload_json,quote_json,created_at,expires_at) VALUES(?,?,?,?,unixepoch(),?)",params![id,uid,body.to_string(),q.to_string(),expiry])?;
    q["public"]["quote_id"] = id.into();
    q["public"]["expires_at"] = expiry.into();
    Ok(q["public"].take())
}
fn balance(c: &Connection, uid: i64, delta: i64, currency: &str, order: &str) -> Result<()> {
    let before =
        n(&one(c, "SELECT personal_balance FROM users WHERE id=?", [uid])?["personal_balance"]);
    let after = before
        .checked_add(delta)
        .ok_or(Fault("balance_insufficient"))?;
    require(after >= 0, "balance_insufficient")?;
    c.execute(
        "UPDATE users SET personal_balance=? WHERE id=?",
        [after, uid],
    )?;
    c.execute("INSERT INTO balance_operations(user_id,operation_type,delta_cents,delta_minor,currency,balance_before,balance_after,source,reference_type,reference_id) VALUES(?,?,?,?,?,?,?,'payment','order',?)",
        params![uid,if delta>0{"credit"}else{"debit"},delta,delta,currency,before,after,order])?;
    Ok(())
}
pub fn create(
    c: &mut Connection,
    uid: i64,
    quote_id: &str,
    source: &str,
    idem: &str,
) -> Result<String> {
    keys::validate_idem(idem)?;
    let tx = c.transaction()?;
    let prev = one(
        &tx,
        "SELECT order_id,fingerprint FROM account_operations WHERE user_id=? AND kind='order.create' AND idempotency_key=?",
        params![uid, idem],
    )?;
    if !prev.is_null() {
        require(
            prev["fingerprint"] == digest(quote_id),
            "idempotency_conflict",
        )?;
        return Ok(s(&prev["order_id"]).into());
    }
    let saved = one(
        &tx,
        "SELECT * FROM payment_offers WHERE id=? AND user_id=?",
        params![quote_id, uid],
    )?;
    require(!saved.is_null(), "quote_expired")?;
    if !saved["order_id"].is_null() {
        return Ok(s(&saved["order_id"]).into());
    }
    require(n(&saved["expires_at"]) >= now(), "quote_expired")?;
    let body: Value = serde_json::from_str(s(&saved["payload_json"]))?;
    let details = price(&tx, uid, &body, source)?;
    require(
        serde_json::from_str::<Value>(s(&saved["quote_json"]))? == details,
        "quote_changed",
    )?;
    let q = &details["public"];
    let t = &details["tariff"];
    let promo = &details["promo"];
    let kind = s(&q["payment_type"]);
    let amount_minor = n(&q["charge_minor"]);
    let currency = s(&q["charge_currency"]);
    let description = t["name"].as_str().unwrap_or("WTPN");
    tx.execute("INSERT INTO payments(user_id,tariff_id,vpn_key_id,order_id,payment_type,period_days,status,paid_at,purpose,purpose_data_json,charge_amount,charge_currency,description,base_currency,nominal_amount_minor,payable_amount_minor,balance_deduct_minor,promo_code_id,promo_code,discount_percent,is_promo_free) VALUES(?,?,?,'pending-rust',?,?,'pending',NULL,?,?,?,?,?,?,?,?,?,?,?,?,?)",params![uid,q["tariff_id"].as_i64(),q["key_id"].as_i64(),kind,q["duration_days"].as_i64(),s(&q["purpose"]),body.to_string(),amount(amount_minor,currency),currency,description,s(&q["base_currency"]),n(&q["nominal_amount_minor"]),n(&q["payable_amount_minor"]),n(&q["balance_deduct_minor"]),promo["id"].as_i64(),promo["code"].as_str(),n(&promo["discount_percent"]),promo["discount_percent"]==100])?;
    let pid = tx.last_insert_rowid();
    let order = keys::order_id(pid);
    tx.execute(
        "UPDATE payments SET order_id=?,created_at=CURRENT_TIMESTAMP WHERE id=?",
        params![order, pid],
    )?;
    tx.execute(
        "UPDATE payment_offers SET order_id=? WHERE id=?",
        params![order, quote_id],
    )?;
    tx.execute("INSERT INTO payment_order_terms(order_id,version,source,tariff_json,pricing_json) VALUES(?,1,?,?,?)",params![order,source,t.to_string(),q.to_string()])?;
    if !promo.is_null() {
        tx.execute("INSERT INTO promo_redemptions(promo_code_id,user_id,order_id,code,discount_percent,payment_type,action,original_amount,final_amount) VALUES(?,?,?,?,?,?,?,?,?)",params![n(&promo["id"]),uid,order,s(&promo["code"]),n(&promo["discount_percent"]),kind,s(&q["purpose"]),n(&q["nominal_amount_minor"]),n(&q["payable_amount_minor"])])?;
    }
    let debit = n(&q["balance_deduct_minor"]);
    if debit > 0 && kind != "demo" {
        balance(&tx, uid, -debit, s(&q["base_currency"]), &order)?;
        settlement::record(&tx, &order, "balance_debit", json!({"amount_minor":debit}))?;
    }
    tx.execute("INSERT INTO account_operations(id,user_id,kind,idempotency_key,fingerprint,request_json,result_json,order_id,created_at,completed_at) VALUES(?,?,'order.create',?,?,?,?,?,unixepoch(),unixepoch())",params![token(24),uid,idem,digest(quote_id),json!({"quote_id":quote_id}).to_string(),json!({"order_id":order}).to_string(),order])?;
    if kind == "balance" || amount_minor == 0 && kind != "demo" {
        fulfill(&tx, uid, &order)?;
    }
    tx.commit()?;
    Ok(order)
}
pub fn order(c: &Connection, uid: i64, id: &str) -> Result<Value> {
    let v = one(
        c,
        "SELECT p.*,t.tariff_json,t.pricing_json,t.version AS terms_version,t.source AS terms_source,r.provider_id,r.payment_type AS bound_kind,r.charge_amount AS bound_amount,r.charge_currency AS bound_currency,r.purpose AS bound_purpose,r.metadata_json AS binding_json,r.provider_payment_id,r.payment_url,r.status AS provider_status,a.id AS operation_id FROM payments p LEFT JOIN payment_order_terms t ON t.order_id=p.order_id LEFT JOIN payment_provider_orders r ON r.order_id=p.order_id LEFT JOIN account_operations a ON a.order_id=p.order_id AND a.kind='order.create' WHERE p.order_id=? AND p.user_id=?",
        params![id, uid],
    )?;
    require(!v.is_null(), "order_unavailable")?;
    Ok(v)
}
pub(crate) fn fulfill(c: &Connection, uid: i64, id: &str) -> Result<()> {
    let v = order(c, uid, id)?;
    if v["status"] == "paid" {
        return Ok(());
    }
    require(
        v["status"] == "pending"
            && (!v["provider_confirmed_at"].is_null()
                || v["provider_status"] == "succeeded"
                || !v["operation_id"].is_null()
                    && (v["payment_type"] == "balance"
                        || s(&v["charge_amount"]).parse::<Decimal>()?.is_zero())),
        "order_unavailable",
    )?;
    let tariff = settlement::validate(&v)?;
    let debit = n(&v["balance_deduct_minor"]);
    require(
        debit >= 0 && debit <= n(&v["nominal_amount_minor"]),
        "order_unavailable",
    )?;
    if debit > 0 && !settlement::debited(c, &v)? {
        balance(c, uid, -debit, s(&v["base_currency"]), id)?;
        settlement::record(c, id, "balance_debit", json!({"amount_minor":debit}))?;
    }
    let kid = if let Some(meta) = settlement::completed(c, id, "purpose")? {
        settlement::applied(c, &v, &meta)?
    } else {
        let kid = match s(&v["purpose"]) {
            "key_purchase" => Some(keys::draft(c, uid, &tariff)?),
            "key_renewal" => {
                let key = n(&v["vpn_key_id"]);
                let old = api::owned(c, uid, key)?;
                let days = n(&tariff["duration_days"]);
                require(
                    old["first_use_duration_ms"].is_null() && old["group_id"] == tariff["group_id"],
                    "action_unavailable",
                )?;
                let purchased =
                    (tariff["traffic_limit_gb"].as_f64().unwrap_or(0.0) * 1073741824.) as i64;
                let base = if n(&old["traffic_limit"]) > 0 {
                    n(&old["traffic_limit"])
                } else {
                    n(&old["traffic_used"])
                };
                let limit = if purchased > 0 {
                    base.checked_add(purchased).context("traffic overflow")?
                } else {
                    0
                };
                c.execute("UPDATE vpn_keys SET expires_at=CASE WHEN ?=0 THEN NULL ELSE datetime(MAX(unixepoch(),coalesce(unixepoch(expires_at),0))+?*86400,'unixepoch') END,tariff_id=?,traffic_limit=?,traffic_limit_override=NULL,max_ips_override=NULL,traffic_notified_pct=100 WHERE id=? AND user_id=?",params![days,days,n(&tariff["id"]),limit,key,uid])?;
                c.execute("INSERT INTO key_operation_log(vpn_key_id,user_id,operation_type,delta_days,source,reference_type,reference_id,expires_before,expires_after) SELECT id,user_id,'renew',?,'payment','order',?,?,expires_at FROM vpn_keys WHERE id=?",params![days,id,old["expires_at"].as_str(),key])?;
                Some(key)
            }
            "balance_topup" => {
                balance(
                    c,
                    uid,
                    n(&v["nominal_amount_minor"]),
                    s(&v["base_currency"]),
                    id,
                )?;
                None
            }
            _ => bail!(Fault("order_unavailable")),
        };
        if let Some(kid) = kid {
            c.execute("INSERT INTO key_entitlements(key_id,order_id,tariff_json) VALUES(?,?,?) ON CONFLICT(key_id) DO UPDATE SET order_id=excluded.order_id,tariff_json=excluded.tariff_json",params![kid,id,s(&v["tariff_json"])])?;
        }
        settlement::record(
            c,
            id,
            "purpose",
            json!({"key_id":kid,"operation":v["purpose"]}),
        )?;
        kid
    };
    if let Some(pid) = v["promo_code_id"].as_i64()
        && one(
            c,
            "SELECT status FROM promo_redemptions WHERE order_id=? AND user_id=? AND promo_code_id=?",
            params![id, uid, pid],
        )?["status"]
            != "applied"
    {
        require(c.execute("UPDATE promo_redemptions SET status='applied',applied_at=CURRENT_TIMESTAMP WHERE order_id=? AND status='reserved'",[id])?==1,"order_unavailable")?;
        c.execute("UPDATE promo_link_visits SET converted_order_id=?,converted_at=CURRENT_TIMESTAMP WHERE id=(SELECT id FROM promo_link_visits WHERE promo_code_id=? AND user_id=? AND converted_order_id IS NULL ORDER BY id DESC LIMIT 1)",params![id,pid,uid])?;
        c.execute(
            "UPDATE promo_codes SET usage_count=usage_count+1 WHERE id=?",
            [pid],
        )?;
        c.execute(
            "UPDATE users SET active_promo_code_id=NULL WHERE id=? AND active_promo_code_id=?",
            [uid, pid],
        )?;
    }
    rewards::apply(c, &v)?;
    let needs_panel =
        v["purpose"] == "key_renewal" && n(&api::owned(c, uid, kid.unwrap())?["server_id"]) > 0;
    c.execute("UPDATE payments SET status='paid',paid_at=CURRENT_TIMESTAMP,provider_confirmed_at=coalesce(provider_confirmed_at,CURRENT_TIMESTAMP),fulfilled_at=CASE WHEN ? THEN NULL ELSE CURRENT_TIMESTAMP END,fulfillment_status=?,vpn_key_id=? WHERE order_id=?",params![needs_panel,if needs_panel{"pending"}else{"completed"},kid,id])?;
    c.execute(
        "UPDATE payment_provider_orders SET status='succeeded' WHERE order_id=?",
        [id],
    )?;
    Ok(())
}
pub fn confirmed(c: &mut Connection, uid: i64, id: &str) -> Result<()> {
    let v = order(c, uid, id)?;
    if v["status"] == "paid" {
        return Ok(());
    }
    if v["provider_confirmed_at"].is_null() {
        let tx = c.transaction()?;
        settlement::acknowledge(&tx, &v)?;
        tx.commit()?;
    }
    let tx = c.transaction()?;
    fulfill(&tx, uid, id)?;
    tx.commit()?;
    Ok(())
}
fn cancel(c: &mut Connection, uid: i64, id: &str) -> Result<()> {
    let tx = c.transaction()?;
    let v = order(&tx, uid, id)?;
    if v["status"] == "canceled" {
        return Ok(());
    }
    require(
        v["status"] == "pending"
            && v["provider_confirmed_at"].is_null()
            && v["provider_status"] != "succeeded"
            && settlement::completed(&tx, id, "purpose")?.is_none()
            && v["origin_extension_id"].is_null(),
        "order_unavailable",
    )?;
    let amount = n(&v["balance_deduct_minor"]);
    if amount > 0 && v["payment_type"] != "demo" && settlement::debited(&tx, &v)? {
        balance(&tx, uid, amount, s(&v["base_currency"]), id)?;
    }
    tx.execute(
        "UPDATE payments SET status='canceled',cancellation_source='local' WHERE order_id=?",
        [id],
    )?;
    tx.execute(
        "UPDATE promo_redemptions SET status='canceled' WHERE order_id=? AND status='reserved'",
        [id],
    )?;
    tx.commit()?;
    Ok(())
}
pub async fn fetch(app: &App, uid: i64, id: &str) -> Result<Value> {
    let id = id.to_string();
    db::run(&app.db, move |c| order(c, uid, &id)).await
}
pub async fn process(app: &App, uid: i64, id: &str, action: &str) -> Result<Value> {
    let guard = keys::lock(uid).lock().await;
    let mut v = fetch(app, uid, id).await?;
    let pending = v["status"] == "pending";
    if pending && (!v["provider_confirmed_at"].is_null() || v["provider_status"] == "succeeded") {
        let order = id.to_string();
        db::run(&app.db, move |c| confirmed(c, uid, &order)).await?;
        v = fetch(app, uid, id).await?;
    } else if action == "cancel" && pending {
        gateway::cancel(app, uid, &v).await?;
        v = fetch(app, uid, id).await?;
    }
    if action == "cancel" && v["status"] != "paid" {
        let order = id.to_string();
        db::run(&app.db, move |c| cancel(c, uid, &order)).await?;
        v = fetch(app, uid, id).await?;
    }
    let kind = s(&v["payment_type"]).to_owned();
    let presentation = match kind.as_str() {
        "stars" | "cards" => "telegram_invoice",
        "demo" => "placeholder",
        "balance" => "balance",
        _ => "link",
    };
    if v["status"] == "pending"
        && presentation == "telegram_invoice"
        && v["terms_source"] == "mini_app"
        && action == "start"
        && s(&v["payment_url"]).is_empty()
    {
        invoice::issue(app, uid, id, None).await?;
        v = fetch(app, uid, id).await?;
    }
    if v["status"] == "pending"
        && (matches!(action, "start" | "check")
            || (action == "recover" && !v["provider_payment_id"].is_null()))
        && presentation == "link"
        && (kind != "crypto" || v["provider_payment_id"].is_null())
    {
        settlement::validate(&v)?;
        gateway::update(app, uid, &v).await?;
        v = fetch(app, uid, id).await?;
    }
    let kid = n(&v["vpn_key_id"]);
    let mut access = Value::Null;
    if v["status"] == "paid"
        && kid > 0
        && v["terms_version"] == 1
        && v["origin_extension_id"].is_null()
    {
        let key = db::run(&app.db, move |c| api::owned(c, uid, kid)).await?;
        if v["purpose"] == "key_renewal" && v["fulfillment_status"] == "pending" {
            lifecycle::provision(app, &key).await?;
            let order = id.to_owned();
            db::run(&app.db,move|c|{let tx=c.transaction()?;settlement::record(&tx,&order,"panel_access",json!({"key_id":kid}))?;tx.execute("UPDATE payments SET fulfillment_status='completed',fulfilled_at=CURRENT_TIMESTAMP WHERE order_id=?",[order])?;tx.commit()?;Ok(())}).await?;
            v["fulfillment_status"] = json!("completed");
        }
        drop(guard);
        let mut summary = db::run(&app.db, move |c| api::summary(c, uid, kid)).await?;
        if summary["access_status"] == "unconfigured"
            && summary["servers"].as_array().is_some_and(|x| x.len() == 1)
        {
            let sid = n(&summary["servers"][0]["id"]);
            if keys::mutate(
                app,
                uid,
                kid,
                "configure",
                json!({"server_id":sid}),
                format!("order-{id}"),
            )
            .await
            .is_ok()
            {
                summary["access_status"] = json!("ready");
            }
        }
        access = summary["access_status"].clone();
    }
    let mut out = json!({"provider_confirmed":!v["provider_confirmed_at"].is_null(),"can_check":v["status"]=="pending"&&presentation=="link"&&kind!="crypto","subscription_id":v["vpn_key_id"],"access_status":access,"presentation":presentation});
    for k in [
        "order_id",
        "operation_id",
        "tariff_id",
        "description",
        "purpose",
        "status",
        "fulfillment_status",
        "provider_status",
        "payment_type",
        "base_currency",
        "nominal_amount_minor",
        "payable_amount_minor",
        "balance_deduct_minor",
        "charge_amount",
        "charge_currency",
        "payment_url",
    ] {
        out[k] = v[k].clone();
    }
    Ok(out)
}
pub async fn endpoint(
    app: &App,
    uid: i64,
    p: &[&str],
    post: bool,
    b: Value,
    idem: String,
    source: String,
) -> Result<Value> {
    match (post, p) {
        (true, ["quotes"]) => db::run(&app.db, move |c| quote(c, uid, b, &source)).await,
        (true, ["orders"] | ["balance", "topups"]) => {
            let id = db::run(&app.db, move |c| {
                create(c, uid, s(&b["quote_id"]), &source, &idem)
            })
            .await?;
            process(app, uid, &id, "start").await
        }
        (false, ["orders", id]) => process(app, uid, id, "read").await,
        (true, ["orders", id, "method"]) => {
            let existing = fetch(app, uid, id).await?;
            if existing["status"] == "paid" {
                return process(app, uid, id, "read").await;
            }
            require(existing["status"] == "pending", "order_unavailable")?;
            require(
                existing["payment_type"] == b["payment_type"],
                "quote_changed",
            )?;
            process(app, uid, id, "start").await
        }
        (true, ["orders", id, action @ ("cancel" | "check")]) => {
            process(app, uid, id, action).await
        }
        _ => bail!(Fault("route_not_found")),
    }
}
#[test]
fn balance_order() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let uid = db::user(&c, &Value::Null, "")?;
    set(&c, "referral_enabled", "1")?;
    set(&c, "referral_reward_type", "balance")?;
    c.execute("UPDATE users SET personal_balance=10000", [])?;
    c.execute("INSERT INTO tariffs(name,duration_days,duration_value,duration_unit,group_id,price_minor) VALUES('QA',0,2,'hour',1,2500)",[])?;
    c.execute("INSERT INTO servers(name,host,port,web_base_path,login,password) VALUES('QA','localhost',19245,'/','','')",[])?;
    c.execute("INSERT INTO server_groups VALUES(1,1)", [])?;
    let q = quote(
        &c,
        uid,
        json!({"payment_type":"balance","tariff_id":2,"purpose":"key_purchase"}),
        "site",
    )?;
    let id = create(&mut c, uid, s(&q["quote_id"]), "site", "op1")?;
    assert_eq!(id, create(&mut c, uid, s(&q["quote_id"]), "site", "op1")?);
    assert_eq!(order(&c, uid, &id)?["status"], "paid");
    assert_eq!(
        one(&c, "SELECT personal_balance FROM users", [])?["personal_balance"],
        7500
    );
    assert_eq!(
        one(&c, "SELECT first_use_duration_ms FROM vpn_keys", [])?["first_use_duration_ms"],
        7200000
    );
    assert!(order(&c, uid + 1, &id).is_err());
    db::check(&c)
}
