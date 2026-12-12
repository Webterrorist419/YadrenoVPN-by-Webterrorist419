//! Provider-side verification. Browser redirects never authorize fulfillment.
use crate::*;
use reqwest::{Client, RequestBuilder};
use rust_decimal::Decimal;
use std::str::FromStr;
const ERR: &str = "payment_method_unavailable";
const CRYPTO: &str = "https://pay.crypt.bot/api";
const YOO: &str = "https://api.yookassa.ru/v3/payments";
const STRIPE: &str = "https://api.stripe.com/v1/checkout/sessions";
const WATA: &str = "https://api.wata.pro/api/h2h";
const CARD: &str = "https://cardlink.link/api/v1/bill";
const PLATEGA: &str = "https://app.platega.io";
const NOW: &str = "https://api.nowpayments.io/v1";
async fn send(request: RequestBuilder) -> Result<Value> {
    let res = request
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| Fault(ERR))?;
    require(res.status().is_success(), ERR)?;
    Ok(res.json().await.map_err(|_| Fault(ERR))?)
}
fn string(v: &Value) -> String {
    if v.is_number() {
        v.to_string()
    } else {
        s(v).to_string()
    }
}
fn currency(v: &Value) -> Option<Decimal> {
    Decimal::from_str(&string(v)).ok()
}
fn number(v: &Value) -> Result<Value> {
    let value = serde_json::from_str::<Value>(s(v)).map_err(|_| Fault(ERR))?;
    require(value.is_number() && currency(v) == currency(&value), ERR)?;
    Ok(value)
}
fn money(order: &Value, amount: &Value, code: &Value) -> bool {
    let expected = currency(&order["charge_amount"]);
    expected.is_some_and(|x| x > Decimal::ZERO)
        && expected == currency(amount)
        && s(&order["charge_currency"]).eq_ignore_ascii_case(s(code))
}
fn candidate(v: &Value, fields: &[&str]) -> String {
    fields
        .iter()
        .map(|k| string(&v[k]))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}
fn paytabs(k: &Value) -> Result<&'static str> {
    Ok(match s(&k["paytabs_region"]) {
        "AE" => "https://secure.paytabs.com",
        "SA" => "https://secure.paytabs.sa",
        "EG" => "https://secure-egypt.paytabs.com",
        "OM" => "https://secure-oman.paytabs.com",
        "JO" => "https://secure-jordan.paytabs.com",
        "KW" => "https://secure-kuwait.paytabs.com",
        "IQ" => "https://secure-iraq.paytabs.com",
        "MA" => "https://secure-morocco.paytabs.com",
        "QA" => "https://secure-doha.paytabs.com",
        "GLOBAL" => "https://secure-global.paytabs.com",
        _ => bail!(Fault(ERR)),
    })
}
fn myfatoorah(k: &Value) -> Result<&'static str> {
    Ok(match s(&k["myfatoorah_region"]) {
        "KW" | "BH" | "JO" | "OM" => "https://api.myfatoorah.com",
        "AE" => "https://api-ae.myfatoorah.com",
        "SA" => "https://api-sa.myfatoorah.com",
        "QA" => "https://api-qa.myfatoorah.com",
        "EG" => "https://api-eg.myfatoorah.com",
        "TEST" => "https://apitest.myfatoorah.com",
        _ => bail!(Fault(ERR)),
    })
}
async fn paypal(http: &Client, k: &Value) -> Result<(String, String)> {
    let endpoint = match s(&k["paypal_environment"]) {
        "live" => "https://api-m.paypal.com",
        "sandbox" => "https://api-m.sandbox.paypal.com",
        _ => bail!(Fault(ERR)),
    };
    let response = send(
        http.post(format!("{endpoint}/v1/oauth2/token"))
            .basic_auth(
                s(&k["paypal_client_id"]),
                Some(s(&k["paypal_client_secret"])),
            )
            .form(&[("grant_type", "client_credentials")]),
    )
    .await?;
    let token = s(&response["access_token"]);
    require(!token.is_empty(), ERR)?;
    Ok((format!("{endpoint}/v2/checkout/orders"), token.to_owned()))
}
async fn create(app: &App, v: &Value, k: &Value) -> Result<(String, String)> {
    let http = &app.http;
    let order = s(&v["order_id"]);
    let method = s(&v["payment_type"]);
    let amount = number(&v["charge_amount"])?;
    let raw = s(&v["charge_amount"]);
    let cur = s(&v["charge_currency"]);
    let desc = s(&v["description"]).chars().take(120).collect::<String>();
    let back = if !app.origin.is_empty() {
        format!("{}/#payment/{order}", app.origin)
    } else {
        format!(
            "https://t.me/{}?start=payment_{order}",
            s(&k["web_bot_username"])
        )
    };
    let once = digest(format!(
        "{}-{method}-{order}",
        s(&k["yadreno_admin_application_id"])
    ));
    let pair = match method {
        "crypto" => {
            let item = crypto_item(s(&k["crypto_item_url"]))?;
            let cents = crypto_cents(v)?;
            (
                order.into(),
                format!("https://t.me/Ya_SellerBot?start=item-{item}---{order}-{cents}"),
            )
        }
        "yookassa_qr" => {
            let money = json!({"value":raw,"currency":cur});
            let body = json!({"amount":money,"capture":true,"description":desc,"confirmation":{"type":"redirect","return_url":back},"metadata":{"order_id":order},"receipt":{"customer":{"email":format!("user_{order}@t.me")},"items":[{"description":desc,"quantity":"1.00","amount":money,"vat_code":1,"payment_mode":"full_prepayment","payment_subject":"service"}]}});
            let r = send(
                http.post(YOO)
                    .basic_auth(
                        s(&k["yookassa_shop_id"]),
                        Some(s(&k["yookassa_secret_key"])),
                    )
                    .header("Idempotence-Key", once)
                    .json(&body),
            )
            .await?;
            (
                string(&r["id"]),
                string(&r["confirmation"]["confirmation_url"]),
            )
        }
        "stripe" => {
            let units = settlement::minor(v)?.to_string();
            let r = send(
                http.post(STRIPE)
                    .bearer_auth(s(&k["stripe_secret_key"]))
                    .header("Idempotency-Key", once)
                    .form(&[
                        ("mode", "payment"),
                        ("success_url", &back),
                        ("cancel_url", &back),
                        ("client_reference_id", order),
                        ("metadata[order_id]", order),
                        ("line_items[0][price_data][currency]", "usd"),
                        ("line_items[0][price_data][unit_amount]", &units),
                        ("line_items[0][price_data][product_data][name]", &desc),
                        ("line_items[0][quantity]", "1"),
                        ("adaptive_pricing[enabled]", "false"),
                    ]),
            )
            .await?;
            (string(&r["id"]), string(&r["url"]))
        }
        "cryptobot" => {
            let r=send(http.post(format!("{CRYPTO}/createInvoice")).header("Crypto-Pay-API-Token",s(&k["cryptobot_api_token"])).json(&json!({"currency_type":"fiat","fiat":cur,"amount":raw,"description":desc,"payload":order,"expires_in":3600}))).await?;
            (
                string(&r["result"]["invoice_id"]),
                candidate(&r["result"], &["bot_invoice_url", "pay_url"]),
            )
        }
        "wata" => {
            let r=send(http.post(format!("{WATA}/links/")).bearer_auth(s(&k["wata_jwt_token"])).json(&json!({"amount":amount,"currency":cur,"description":desc,"orderId":order,"successRedirectUrl":back,"failRedirectUrl":back}))).await?;
            (
                candidate(&r, &["id", "linkId", "uuid"]),
                candidate(&r, &["url", "paymentUrl"]),
            )
        }
        "platega" => {
            let r=send(http.post(format!("{PLATEGA}/v2/transaction/process")).header("X-MerchantId",s(&k["platega_merchant_id"])).header("X-Secret",s(&k["platega_secret"])).json(&json!({"paymentDetails":{"amount":amount,"currency":cur},"description":desc,"return":back,"failedUrl":back,"payload":order}))).await?;
            (
                candidate(&r, &["id", "transactionId", "uuid"]),
                candidate(&r, &["redirect", "redirectUrl", "url", "paymentUrl"]),
            )
        }
        "cardlink" => {
            let r = send(
                http.post(format!("{CARD}/create"))
                    .bearer_auth(s(&k["cardlink_api_token"]))
                    .form(&[
                        ("shop_id", s(&k["cardlink_shop_id"])),
                        ("amount", raw),
                        ("currency_in", cur),
                        ("order_id", order),
                        ("description", &desc),
                        ("name", &desc),
                        ("type", "normal"),
                        ("return_url", &back),
                        ("success_url", &back),
                        ("fail_url", &back),
                    ]),
            )
            .await?;
            let data = r.get("success").filter(|x| x.is_object()).unwrap_or(&r);
            (
                candidate(data, &["bill_id", "id", "uuid"]),
                candidate(data, &["link_page_url", "url", "payment_url"]),
            )
        }
        "paypal" => {
            let (api, access) = paypal(http, k).await?;
            let r=send(http.post(api).bearer_auth(access).header("PayPal-Request-Id",&once[..36]).json(&json!({"intent":"CAPTURE","purchase_units":[{"reference_id":order,"custom_id":order,"description":desc,"amount":{"currency_code":cur,"value":raw}}],"payment_source":{"paypal":{"experience_context":{"return_url":back,"cancel_url":back,"user_action":"PAY_NOW","shipping_preference":"NO_SHIPPING"}}}}))).await?;
            let link = r["links"]
                .as_array()
                .and_then(|a| {
                    a.iter()
                        .find(|i| matches!(s(&i["rel"]), "approve" | "payer-action"))
                })
                .ok_or(Fault(ERR))?;
            (string(&r["id"]), string(&link["href"]))
        }
        "paytabs" => {
            let r=send(http.post(format!("{}/payment/request",paytabs(k)?)).header("Authorization",s(&k["paytabs_server_key"])).json(&json!({"profile_id":s(&k["paytabs_profile_id"]).parse::<i64>()?,"tran_type":"sale","tran_class":"ecom","cart_id":order,"cart_description":desc,"cart_currency":cur,"cart_amount":amount}))).await?;
            require(
                r["cart_id"] == order && money(v, &r["cart_amount"], &r["cart_currency"]),
                ERR,
            )?;
            (string(&r["tran_ref"]), string(&r["redirect_url"]))
        }
        "myfatoorah" => {
            let r=send(http.post(format!("{}/v3/payments",myfatoorah(k)?)).bearer_auth(s(&k["myfatoorah_api_token"])).header("Idempotency-Key",once).json(&json!({"Order":{"Amount":amount,"Currency":cur,"ExternalIdentifier":order},"IntegrationUrls":{"Redirection":back}}))).await?;
            (
                string(&r["Data"]["InvoiceId"]),
                string(&r["Data"]["PaymentURL"]),
            )
        }
        "nowpayments" => {
            let r=send(http.post(format!("{NOW}/invoice")).header("x-api-key",s(&k["nowpayments_api_key"])).json(&json!({"price_amount":amount,"price_currency":"usd","order_id":order,"order_description":desc,"success_url":back,"cancel_url":back}))).await?;
            (string(&r["id"]), string(&r["invoice_url"]))
        }
        _ => bail!(Fault(ERR)),
    };
    require(
        !pair.0.is_empty() && pair.0.len() < 256 && imports::validate(&pair.1)?.scheme() == "https",
        ERR,
    )?;
    Ok(pair)
}
fn verified(v: &Value, r: &Value) -> bool {
    let ext = s(&v["provider_payment_id"]);
    let order = s(&v["order_id"]);
    if ext.is_empty() || order.is_empty() {
        return false;
    }
    match s(&v["payment_type"]) {
        "yookassa_qr" => {
            r["id"] == ext
                && r["metadata"]["order_id"] == order
                && r["status"] == "succeeded"
                && r["paid"] == true
                && money(v, &r["amount"]["value"], &r["amount"]["currency"])
        }
        "stripe" => {
            r["id"] == ext
                && r["client_reference_id"] == order
                && r["metadata"]["order_id"] == order
                && r["mode"] == "payment"
                && r["payment_status"] == "paid"
                && r["amount_total"]
                    .as_i64()
                    .is_some_and(|x| money(v, &json!(payment::amount(x, "USD")), &r["currency"]))
        }
        "cryptobot" => {
            string(&r["invoice_id"]) == ext
                && r["currency_type"] == "fiat"
                && r["payload"] == order
                && r["status"] == "paid"
                && money(v, &r["amount"], &r["fiat"])
        }
        "platega" => {
            candidate(r, &["id", "transactionId"]) == ext
                && r["payload"] == order
                && r["status"] == "CONFIRMED"
                && money(
                    v,
                    &r["paymentDetails"]["amount"],
                    &r["paymentDetails"]["currency"],
                )
        }
        "wata" => r["items"].as_array().is_some_and(|a| {
            a.iter().any(|t| {
                t["orderId"] == order
                    && t["status"] == "Paid"
                    && money(v, &t["amount"], &t["currency"])
            })
        }),
        "cardlink" => {
            candidate(r, &["bill_id", "id"]) == ext
                && r["order_id"] == order
                && matches!(s(&r["status"]), "SUCCESS" | "PAID")
                && money(v, &r["amount"], &r["currency_in"])
        }
        "paytabs" => {
            r["tran_ref"] == ext
                && r["cart_id"] == order
                && r["payment_result"]["response_status"] == "A"
                && s(&r["tran_type"]).eq_ignore_ascii_case("sale")
                && money(v, &r["cart_amount"], &r["cart_currency"])
        }
        "myfatoorah" => {
            string(&r["Invoice"]["Id"]) == ext
                && r["Invoice"]["ExternalIdentifier"] == order
                && r["Invoice"]["Status"] == "PAID"
                && money(
                    v,
                    &r["Amount"]["ValueInBaseCurrency"],
                    &r["Amount"]["BaseCurrency"],
                )
                && r["Transactions"].as_array().is_some_and(|a| {
                    a.iter().any(|t| {
                        t["Status"] == "SUCCESS" && !t["PaymentId"].is_null() && !t["Id"].is_null()
                    })
                })
        }
        "paypal" => {
            let u = &r["purchase_units"][0];
            let capture = &u["payments"]["captures"][0];
            r["id"] == ext
                && r["intent"] == "CAPTURE"
                && r["status"] == "COMPLETED"
                && r["purchase_units"].as_array().is_some_and(|a| a.len() == 1)
                && u["reference_id"] == order
                && u["custom_id"] == order
                && capture["status"] == "COMPLETED"
                && money(
                    v,
                    &capture["amount"]["value"],
                    &capture["amount"]["currency_code"],
                )
        }
        "nowpayments" => {
            string(&r["invoice_id"]) == ext
                && r["order_id"] == order
                && r["payment_status"] == "finished"
                && money(v, &r["price_amount"], &r["price_currency"])
                && matches!((currency(&r["actually_paid"]),currency(&r["pay_amount"])),(Some(paid),Some(due)) if due>Decimal::ZERO&&paid>=due)
        }
        _ => false,
    }
}
async fn check(http: &Client, v: &Value, k: &Value) -> Result<bool> {
    let ext = s(&v["provider_payment_id"]);
    require(!ext.is_empty() && ext != "." && ext != "..", ERR)?;
    let id = panel::encode(ext);
    let order = s(&v["order_id"]);
    let result=match s(&v["payment_type"]){
        "stripe"=>send(http.get(format!("{STRIPE}/{id}")).bearer_auth(s(&k["stripe_secret_key"]))).await?,
        "cryptobot"=>send(http.get(format!("{CRYPTO}/getInvoices")).header("Crypto-Pay-API-Token",s(&k["cryptobot_api_token"])).query(&[("invoice_ids",ext)])).await?["result"]["items"][0].clone(),
        "yookassa_qr"=>send(http.get(format!("{YOO}/{id}")).basic_auth(s(&k["yookassa_shop_id"]),Some(s(&k["yookassa_secret_key"])))).await?,
        "platega"=>send(http.get(format!("{PLATEGA}/transaction/{id}")).header("X-MerchantId",s(&k["platega_merchant_id"])).header("X-Secret",s(&k["platega_secret"]))).await?,
        "wata"=>send(http.get(format!("{WATA}/v2/transactions")).bearer_auth(s(&k["wata_jwt_token"])).query(&[("OrderId",order),("Statuses","Paid"),("MaxResultCount","100")])).await?,
        "cardlink"=>{let data=send(http.get(format!("{CARD}/status")).bearer_auth(s(&k["cardlink_api_token"])).query(&[("id",ext)])).await?;data.get("success").filter(|x|x.is_object()).cloned().unwrap_or(data)},
        "myfatoorah"=>send(http.get(format!("{}/v3/invoices/{id}",myfatoorah(k)?)).bearer_auth(s(&k["myfatoorah_api_token"]))).await?["Data"].clone(),
        "paytabs"=>send(http.post(format!("{}/payment/query",paytabs(k)?)).header("Authorization",s(&k["paytabs_server_key"])).json(&json!({"profile_id":s(&k["paytabs_profile_id"]).parse::<i64>()?,"tran_ref":ext}))).await?,
        "paypal"=>{
            let (base,access)=paypal(http,k).await?;
            let r=send(http.get(format!("{base}/{id}")).bearer_auth(&access)).await?;
            let unit=&r["purchase_units"][0];
            if r["status"]=="APPROVED"{
                require(r["id"]==ext&&r["intent"]=="CAPTURE"&&r["purchase_units"].as_array().is_some_and(|x|x.len()==1)&&unit["custom_id"]==order&&unit["reference_id"]==order&&money(v,&unit["amount"]["value"],&unit["amount"]["currency_code"]),ERR)?;
                send(http.post(format!("{base}/{id}/capture")).bearer_auth(access).header("PayPal-Request-Id",&digest(format!("capture-{id}"))[..36]).header("Prefer","return=representation").json(&json!({}))).await?;
                send(http.get(format!("{base}/{id}")).bearer_auth(paypal(http,k).await?.1)).await?
            }else{r}
        },
        "nowpayments"=>{
            let access=send(http.post(format!("{NOW}/auth")).json(&json!({"email":k["nowpayments_email"],"password":k["nowpayments_password"]}))).await?;
            for page in 0..50{
                let r=send(http.get(format!("{NOW}/payment/?invoiceId={id}&limit=100&page={page}")).header("x-api-key",s(&k["nowpayments_api_key"])).bearer_auth(s(&access["token"]))).await?;
                for item in r["data"].as_array().ok_or(Fault(ERR))?{
                    if string(&item["invoice_id"])!=ext{continue}
                    let pid=string(&item["payment_id"]);
                    require(!pid.is_empty()&&pid.bytes().all(|b|b.is_ascii_digit()),ERR)?;
                    let row=send(http.get(format!("{NOW}/payment/{pid}")).header("x-api-key",s(&k["nowpayments_api_key"]))).await?;
                    if string(&row["payment_id"])==pid&&verified(v,&row){return Ok(true)}
                }
                if n(&r["pagesCount"])<=page+1{break}
            }
            return Ok(false)
        },
        _=>bail!(Fault(ERR))
    };
    Ok(verified(v, &result))
}
async fn config(app: &App) -> Result<Value> {
    db::run(&app.db, |c| {
        let mut settings = json!({});
        for row in rows(c, "SELECT key,value FROM settings", [])? {
            settings[s(&row["key"])] = row["value"].clone();
        }
        Ok(settings)
    })
    .await
}
pub async fn cancel(app: &App, uid: i64, v: &Value) -> Result<()> {
    let Some(ext) = v["provider_payment_id"].as_str() else {
        return Ok(());
    };
    settlement::validate(v)?;
    let method = s(&v["payment_type"]);
    if matches!(method, "stars" | "cards" | "crypto") {
        return Ok(());
    }
    let k = config(app).await?;
    if method == "cryptobot" {
        let token = s(&k["cryptobot_api_token"]);
        let resp = send(
            app.http
                .get(format!("{CRYPTO}/getInvoices"))
                .header("Crypto-Pay-API-Token", token)
                .query(&[("invoice_ids", ext)]),
        )
        .await?;
        let item = &resp["result"]["items"][0];
        require(
            resp["ok"] == true
                && string(&item["invoice_id"]) == ext
                && item["currency_type"] == "fiat"
                && item["payload"] == v["order_id"]
                && money(v, &item["amount"], &item["fiat"]),
            ERR,
        )?;
        match s(&item["status"]) {
            "active" => {
                let deleted = send(
                    app.http
                        .post(format!("{CRYPTO}/deleteInvoice"))
                        .header("Crypto-Pay-API-Token", token)
                        .json(&json!({"invoice_id":ext.parse::<i64>()?})),
                )
                .await?;
                require(deleted["ok"] == true && deleted["result"] == true, ERR)?;
                return Ok(());
            }
            "expired" => return Ok(()),
            "paid" => {}
            _ => bail!(Fault(ERR)),
        }
    } else if !check(&app.http, v, &k).await? {
        return require(method != "wata", "order_unavailable");
    }
    let id = s(&v["order_id"]).to_string();
    db::run(&app.db, move |c| payment::confirmed(c, uid, &id)).await
}

fn claim(c: &Connection, id: &str, method: &str) -> Result<()> {
    let safe = matches!(method, "yookassa_qr" | "stripe" | "paypal" | "crypto");
    require(c.execute("INSERT INTO payment_effects(order_id,effect_name) VALUES(?,'rust_invoice_create')
        ON CONFLICT(order_id,effect_name) DO UPDATE SET attempts=attempts+1,updated_at=CURRENT_TIMESTAMP
        WHERE ? AND status='started' AND created_at>=datetime('now','-5 hours')",params![id,safe])?==1,"payment_preparation_pending")
}

pub async fn update(app: &App, uid: i64, v: &Value) -> Result<()> {
    let k = config(app).await?;
    let id = s(&v["order_id"]).to_string();
    if v["provider_payment_id"].is_null() {
        let order = id.clone();
        let method = s(&v["payment_type"]).to_owned();
        db::run(&app.db, move |c| claim(c, &order, &method)).await?;
        let (ext, url) = create(app, v, &k).await?;
        db::run(&app.db,move|c|{
            let tx=c.transaction()?;
            require(tx.execute("INSERT INTO payment_provider_orders(order_id,provider_id,payment_type,provider_payment_id,payment_url,purpose,charge_amount,charge_currency) SELECT order_id,payment_type,payment_type,?,?,purpose,charge_amount,charge_currency FROM payments WHERE order_id=? AND user_id=? AND status='pending'
                ON CONFLICT(order_id) DO UPDATE SET payment_url=excluded.payment_url,provider_payment_id=excluded.provider_payment_id WHERE payment_provider_orders.provider_payment_id IS NULL AND payment_provider_orders.payment_type=excluded.payment_type",params![ext,url,id,uid])?==1,ERR)?;
            settlement::record(&tx,&id,"rust_invoice_create",json!({}))?;
            tx.commit()?;
            Ok(())
        }).await?;
    } else if check(&app.http, v, &k).await? {
        db::run(&app.db, move |c| payment::confirmed(c, uid, &id)).await?;
    }
    Ok(())
}
fn crypto_item(raw: &str) -> Result<String> {
    let parsed = url::Url::parse(raw)?;
    let param = parsed
        .query_pairs()
        .find(|(name, _)| name == "start")
        .ok_or(Fault(ERR))?
        .1;
    let item = param
        .strip_prefix("item-")
        .and_then(|p| p.split('-').next())
        .ok_or(Fault(ERR))?;
    require(
        !item.is_empty()
            && item.len() <= 48
            && item.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        ERR,
    )?;
    Ok(item.to_owned())
}
fn crypto_cents(v: &Value) -> Result<i64> {
    use rust_decimal::prelude::ToPrimitive;
    let value = currency(&v["charge_amount"])
        .and_then(|v| v.checked_mul(100.into()))
        .ok_or(Fault(ERR))?;
    require(
        value.fract().is_zero() && v["charge_currency"] == "USDT" && value > Decimal::ZERO,
        ERR,
    )?;
    Ok(value.to_i64().ok_or(Fault(ERR))?)
}
fn signature(raw: &str, secret: &str) -> Result<String> {
    use hmac::{Hmac, Mac};
    require(!secret.is_empty(), ERR)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(raw.as_bytes());
    let bytes = mac.finalize().into_bytes();
    let mut num = bytes[..11]
        .iter()
        .fold(0u128, |x, y| x * 256 + u128::from(*y));
    let mut digits = vec![];
    loop {
        digits.push(
            b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"[(num % 62) as usize]
                as char,
        );
        num /= 62;
        if num == 0 {
            break;
        }
    }
    Ok(digits.into_iter().rev().collect())
}
pub fn crypto_confirm(c: &mut Connection, uid: i64, raw: &str) -> Result<String> {
    use subtle::ConstantTimeEq;
    let (data, sig) = raw.rsplit_once('-').ok_or(Fault(ERR))?;
    let expected = signature(data, &setting(c, "crypto_secret_key")?)?;
    require(bool::from(expected.as_bytes().ct_eq(sig.as_bytes())), ERR)?;
    let parts = data.split('-').collect::<Vec<_>>();
    require(
        parts.len() >= 6
            && parts[0] == "bill1"
            && parts[2] == crypto_item(&setting(c, "crypto_item_url")?)?,
        ERR,
    )?;
    let id = parts[1];
    let v = payment::order(c, uid, id)?;
    require(
        v["payment_type"] == "crypto"
            && v["provider_payment_id"] == id
            && parts[5].parse::<i64>().unwrap_or_default() >= crypto_cents(&v)?,
        ERR,
    )?;
    payment::confirmed(c, uid, id)?;
    Ok(id.to_string())
}

#[test]
fn payment_contracts() {
    let pairs = [
        (
            "yookassa_qr",
            json!({"id":"id","metadata":{"order_id":"ord"},"status":"succeeded","paid":true,"amount":{"value":"25.00","currency":"RUB"}}),
        ),
        (
            "cryptobot",
            json!({"invoice_id":"id","payload":"ord","status":"paid","currency_type":"fiat","amount":"25","fiat":"RUB"}),
        ),
        (
            "platega",
            json!({"transactionId":"id","payload":"ord","status":"CONFIRMED","paymentDetails":{"amount":25,"currency":"rub"}}),
        ),
        (
            "wata",
            json!({"items":[{"orderId":"ord","amount":25,"currency":"RUB","status":"Paid"}]}),
        ),
        (
            "cardlink",
            json!({"bill_id":"id","order_id":"ord","status":"SUCCESS","amount":"25","currency_in":"RUB"}),
        ),
        (
            "paytabs",
            json!({"tran_ref":"id","cart_id":"ord","payment_result":{"response_status":"A"},"tran_type":"sale","cart_amount":25,"cart_currency":"RUB"}),
        ),
        (
            "myfatoorah",
            json!({"Invoice":{"Id":"id","Status":"PAID","ExternalIdentifier":"ord"},"Amount":{"ValueInBaseCurrency":25,"BaseCurrency":"RUB"},"Transactions":[{"Status":"SUCCESS","Id":"t","PaymentId":"p"}]}),
        ),
        (
            "paypal",
            json!({"id":"id","intent":"CAPTURE","status":"COMPLETED","purchase_units":[{"reference_id":"ord","custom_id":"ord","payments":{"captures":[{"status":"COMPLETED","amount":{"currency_code":"RUB","value":25}}]}}]}),
        ),
        (
            "nowpayments",
            json!({"invoice_id":"id","order_id":"ord","payment_status":"finished","price_currency":"RUB","price_amount":25,"actually_paid":10,"pay_amount":10}),
        ),
    ];
    for (kind, response) in pairs {
        let order = json!({"payment_type":kind,"provider_payment_id":"id","order_id":"ord","charge_amount":"25.00","charge_currency":"RUB"});
        assert!(verified(&order, &response), "{kind}");
        for (field, different) in [
            ("order_id", "other"),
            ("charge_amount", "25.01"),
            ("charge_currency", "USD"),
        ] {
            let mut bad = order.clone();
            bad[field] = json!(different);
            assert!(!verified(&bad, &response), "{kind} {field}");
        }
        assert!(!verified(&order, &Value::Null));
    }
}

#[test]
fn signed_crypto_payment() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let uid = db::user(&c, &json!({"id":98}), "")?;
    for (key, value) in [
        ("crypto_item_url", "https://t.me/Ya_SellerBot?start=item-X"),
        ("crypto_secret_key", "test"),
        ("crypto_enabled", "1"),
        ("referral_enabled", "1"),
        ("referral_reward_type", "balance"),
    ] {
        set(&c, key, value)?;
    }
    let quote = payment::quote(
        &c,
        uid,
        json!({"purpose":"balance_topup","nominal_amount_minor":9500,"payment_type":"crypto"}),
        "telegram",
    )?;
    let id = payment::create(
        &mut c,
        uid,
        s(&quote["quote_id"]),
        "telegram",
        "crypto-test",
    )?;
    c.execute("INSERT INTO payment_provider_orders(order_id,provider_id,payment_type,provider_payment_id) VALUES(?1,'crypto','crypto',?1)",[&id])?;
    let cents = crypto_cents(&payment::order(&c, uid, &id)?)?;
    let callback = |value| -> Result<String> {
        let raw = format!("bill1-{id}-X-1-_-{value}");
        Ok(format!("{raw}-{}", signature(&raw, "test")?))
    };
    let raw = callback(cents)?;
    assert!(crypto_confirm(&mut c, uid, &format!("{raw}a")).is_err());
    assert!(crypto_confirm(&mut c, uid, &callback(cents - 1)?).is_err());
    assert!(crypto_confirm(&mut c, uid + 1, &raw).is_err());
    assert_eq!(crypto_confirm(&mut c, uid, &raw)?, id);
    assert_eq!(crypto_confirm(&mut c, uid, &raw)?, id);
    assert_eq!(
        one(&c, "SELECT personal_balance FROM users WHERE id=?", [uid])?["personal_balance"],
        9500
    );
    Ok(())
}

#[test]
fn verify_paid_amount() {
    let v = json!({"payment_type":"stripe","provider_payment_id":"p","order_id":"q","charge_amount":"25.00","charge_currency":"USD"});
    let mut r = json!({"id":"p","mode":"payment","client_reference_id":"q","metadata":{"order_id":"q"},"payment_status":"paid","amount_total":2500,"currency":"usd"});
    assert!(verified(&v, &r));
    r["amount_total"] = json!(2499);
    assert!(!verified(&v, &r));
    r["amount_total"] = json!(2500);
    r["metadata"]["order_id"] = json!("a");
    assert!(!verified(&v, &r));
}
