//! Telegram Payments for chat and Mini App. The order id is the invoice payload.
//! Receipt options are frozen when preparing the first invoice.
use crate::*;

#[test]
fn migrate_telegram_receipt_and_effects() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let uid = db::user(&c, &Value::Null, "")?;
    c.execute("UPDATE users SET telegram_id=44", [])?;
    set(&c, "cards_provider_token", "test")?;
    let make = |id: &str| -> Result<()> {
        c.execute("INSERT INTO payments(user_id,order_id,payment_type,status,paid_at,purpose,description,charge_amount,charge_currency,nominal_amount_minor,payable_amount_minor)
                   VALUES(?,?,'cards','pending',NULL,'balance_topup','Тест','12.50','RUB',1250,1250)",params![uid,id])?;
        c.execute("INSERT INTO payment_order_terms(order_id,source,version,tariff_json,pricing_json) VALUES(?,'mini_app',1,'{}',?)",params![id,json!({"final_amount":1250}).to_string()])?;
        c.execute("INSERT INTO payment_provider_orders(order_id,provider_id,payment_type,provider_payment_id,charge_amount,charge_currency,purpose)
                    VALUES(?1,'cards','cards',?1,'12.5','RUB','balance_topup')",[id])?;
        Ok(())
    };
    make("OLD")?;
    make("NEXT")?;
    make("PARTIAL")?;
    let v = payment::order(&c, uid, "OLD")?;
    let (args, receipt) = arguments(&c, &v)?;
    assert!(receipt);
    let r: Value = serde_json::from_str(s(&args["provider_data"]))?;
    assert_eq!(r["receipt"]["items"][0]["amount"]["value"], "12.50");
    let mut data = json!({"invoice_payload":"OLD","currency":"RUB","total_amount":1250,"telegram_payment_charge_id":"tg-test"});
    check(&mut c, 44, &data, false)?;
    for _ in 0..2 {
        check(&mut c, 44, &data, true)?;
    }
    data["invoice_payload"] = json!("NEXT");
    assert!(check(&mut c, 44, &data, true).is_err());
    c.execute("UPDATE payments SET provider_confirmed_at=CURRENT_TIMESTAMP,fulfillment_status='failed' WHERE order_id='PARTIAL'",[])?;
    settlement::record(&c, "PARTIAL", "purpose", json!({"already_credited":true}))?;
    payment::confirmed(&mut c, uid, "PARTIAL")?;
    assert_eq!(
        one(&c, "SELECT personal_balance FROM users", [])?["personal_balance"],
        1250
    );
    assert_eq!(payment::order(&c, uid, "PARTIAL")?["status"], "paid");
    assert_eq!(payment::parse_amount("125,50", "RUB"), Some(12550));
    assert_eq!(payment::parse_amount("-125", "RUB"), None);
    assert_eq!(payment::parse_amount("0.001", "RUB"), None);
    Ok(())
}
const ERR: &str = "order_unavailable";

fn arguments(c: &Connection, v: &Value) -> Result<(Value, bool)> {
    settlement::validate(v)?;
    let id = s(&v["order_id"]);
    let amount = settlement::minor(v)?;
    let method = s(&v["payment_type"]);
    let cur = s(&v["charge_currency"]);
    require(
        v["status"] == "pending"
            && v["provider_confirmed_at"].is_null()
            && (method == "cards" && cur != "XTR" || method == "stars" && cur == "XTR"),
        ERR,
    )?;
    let name = setting(c, "web_bot_username")?;
    let title = if name.trim().is_empty() {
        "WTPN"
    } else {
        name.trim()
    };
    let raw = s(&v["description"]).trim();
    let text = if raw.is_empty() { title } else { raw };
    let shorten = |n| text.chars().take(n).collect::<String>();
    let mut args = json!({"title":title.chars().take(32).collect::<String>(),"description":shorten(255),
        "payload":id,"currency":cur,"prices":[{"label":shorten(80),"amount":amount}]});
    let mut receipt = false;
    if method == "cards" {
        let token = setting(c, "cards_provider_token")?;
        require(!token.trim().is_empty(), "payment_method_unavailable")?;
        args["provider_token"] = json!(token);
        let meta: Value = serde_json::from_str(s(&v["binding_json"])).unwrap_or_default();
        receipt = cur == "RUB"
            && meta["yookassa_receipt"]
                .as_bool()
                .unwrap_or(setting(c, "cards_yookassa_receipt")? != "0");
        if receipt {
            args["provider_data"]=json!(json!({"receipt":{"customer":{"email":format!("user_{id}@t.me")},
                 "items":[{"description":shorten(128),"quantity":"1.00","amount":{"value":payment::amount(amount,cur),"currency":cur},
                 "vat_code":1,"payment_mode":"full_prepayment","payment_subject":"service"}]}}).to_string());
        }
    }
    Ok((args, receipt))
}

pub async fn issue(app: &App, uid: i64, id: &str, chat: Option<i64>) -> Result<()> {
    let key = id.to_owned();
    let mut args=db::run(&app.db,move|c|{
        let v=payment::order(c,uid,&key)?;
        if let Some(chat)=chat{
            require(one(c,"SELECT telegram_id FROM users WHERE id=?",[uid])?["telegram_id"]==chat,ERR)?;
        }else{
            require(v["terms_source"]=="mini_app" && n(&one(c,"SELECT telegram_id FROM users WHERE id=?",[uid])?["telegram_id"])>0,ERR)?;
            if !s(&v["payment_url"]).is_empty(){return Ok(Value::Null)}
        }
        let (args,receipt)=arguments(c,&v)?;
        c.execute("INSERT INTO payment_provider_orders(order_id,provider_id,payment_type,purpose,charge_amount,charge_currency,metadata_json)
            SELECT order_id,payment_type,payment_type,purpose,charge_amount,charge_currency,? FROM payments WHERE order_id=?
            ON CONFLICT(order_id) DO NOTHING",params![json!({"yookassa_receipt":receipt}).to_string(),key])?;
        Ok(args)
    }).await?;
    if args.is_null() {
        return Ok(());
    }
    if let Some(chat) = chat {
        args["chat_id"] = json!(chat);
        telegram::call(app, "sendInvoice", args).await?;
    } else {
        let url = telegram::call(app, "createInvoiceLink", args).await?;
        require(s(&url).starts_with("https://t.me/"), "telegram_unavailable")?;
        let key = id.to_owned();
        db::run(&app.db,move|c|{
            require(c.execute("UPDATE payment_provider_orders SET payment_url=?,updated_at=CURRENT_TIMESTAMP WHERE order_id=? AND status='pending' AND coalesce(payment_url,'')=''",params![s(&url),key])?==1,ERR)
        }).await?;
    }
    Ok(())
}

pub fn check(c: &mut Connection, chat: i64, p: &Value, paid: bool) -> Result<()> {
    let uid = n(&one(
        c,
        "SELECT id FROM users WHERE telegram_id=? AND is_banned=0 AND deletion_pending=0 AND merged_into_user_id IS NULL",
        [chat],
    )?["id"]);
    let id = s(&p["invoice_payload"]);
    let v = payment::order(c, uid, id)?;
    settlement::validate(&v)?;
    require(
        matches!(s(&v["payment_type"]), "cards" | "stars")
            && v["charge_currency"] == p["currency"]
            && settlement::minor(&v)? == n(&p["total_amount"])
            && (v["payment_type"] == "stars") == (p["currency"] == "XTR"),
        ERR,
    )?;
    if !paid {
        return require(
            v["status"] == "pending" && v["provider_confirmed_at"].is_null(),
            ERR,
        );
    }
    let charge = s(&p["telegram_payment_charge_id"]);
    require(!charge.trim().is_empty(), ERR)?;
    let tx = c.transaction()?;
    require(one(&tx,"SELECT order_id FROM payment_provider_orders WHERE payment_type IN ('cards','stars') AND provider_payment_id=? AND order_id<>?",params![charge,id])?.is_null(),ERR)?;
    if v["status"] == "paid" {
        return require(v["provider_payment_id"] == charge, ERR);
    }
    require(
        v["status"] == "pending"
            && (v["provider_payment_id"].is_null()
                || v["provider_payment_id"] == id
                || v["provider_payment_id"] == charge),
        ERR,
    )?;
    tx.execute("INSERT INTO payment_provider_orders(order_id,provider_id,payment_type,provider_payment_id,charge_amount,charge_currency,purpose)
        SELECT order_id,payment_type,payment_type,?,charge_amount,charge_currency,purpose FROM payments WHERE order_id=?
        ON CONFLICT(order_id) DO UPDATE SET provider_payment_id=excluded.provider_payment_id,updated_at=CURRENT_TIMESTAMP",params![charge,id])?;
    settlement::acknowledge(&tx, &payment::order(&tx, uid, id)?)?;
    tx.commit()?;
    payment::confirmed(c, uid, id)
}
