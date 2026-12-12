use crate::*;
use axum::http::{Method, Uri};
use std::collections::BTreeMap;
pub async fn handle(
    State(app): State<App>,
    m: Method,
    uri: Uri,
    h: HeaderMap,
    data: Bytes,
) -> Response {
    let mut res = dispatch(&app, m, &uri, &h, data)
        .await
        .unwrap_or_else(fault);
    res.headers_mut()
        .insert("x-content-type-options", "nosniff".parse().unwrap());
    res.headers_mut()
        .insert("referrer-policy", "no-referrer".parse().unwrap());
    if !res.headers().contains_key("cache-control") {
        res.headers_mut()
            .insert("cache-control", "no-store".parse().unwrap());
    }
    res
}
async fn dispatch(app: &App, m: Method, uri: &Uri, h: &HeaderMap, data: Bytes) -> Result<Response> {
    let path = uri.path();
    let post = m == Method::POST;
    require(
        post || m == Method::GET || m == Method::HEAD,
        "method_not_allowed",
    )?;
    if path == "/health" && !post {
        return Ok(Json(json!({"ready":true})).into_response());
    }
    if post && path.starts_with("/webhooks/modules/") {
        return module_jobs::accept(app, path, h, data).await;
    }
    let ui = app
        .ui
        .as_ref()
        .ok_or(Fault("route_not_found"))?
        .read()
        .map_err(|_| Fault("internal_error"))?
        .clone();
    if !post && path.starts_with("/ui/bot-avatar/") {
        return profile::serve(app, path, h);
    }
    if !post && path == "/api/v1/openapi.json" {
        return Ok((
            [("content-type", "application/json")],
            include_str!("account-api.json"),
        )
            .into_response());
    }
    if !post && path == "/api/v1/ui/manifest" {
        let mut res = if header(h, "if-none-match") == ui.etag {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            ui.serve(path).ok_or(Fault("route_not_found"))?
        };
        res.headers_mut().insert("etag", ui.etag.parse()?);
        res.headers_mut()
            .insert("x-ui-platform", ui.platform.parse()?);
        return Ok(res);
    }
    if !post && let Some(r) = ui.serve(path) {
        return Ok(r);
    }
    if !post && path.starts_with("/open-client") {
        return imports::page(&app.lang, path);
    }
    let route = path
        .strip_prefix("/api/v1/")
        .ok_or(Fault("route_not_found"))?;
    let b = if post {
        require(header(h, "origin") == app.origin, "origin_invalid")?;
        require(
            header(h, "content-type").split(';').next() == Some("application/json"),
            "invalid_request",
        )?;
        let body: Value = serde_json::from_slice(&data).map_err(|_| Fault("invalid_request"))?;
        require(body.is_object(), "invalid_request")?;
        body
    } else {
        Value::Null
    };
    let u = auth::current(app, h, post).await?;
    if post && route == "client-import/resolve" {
        return Ok(Json(imports::resolve(app, &b)?).into_response());
    }
    if post && route.starts_with("account/telegram/link") {
        return links::web(app, route, u, b).await;
    }
    if post && (route.starts_with("auth/") || route.starts_with("account/")) {
        return auth::handle(app, route, h, u, b).await;
    }
    let id = n(&u["user_id"]);
    if id == 0 {
        require(
            !post && matches!(route, "bootstrap" | "auth/settings" | "ui/settings"),
            "authentication_required",
        )?;
    }
    let parts = route.split('/').collect::<Vec<_>>();
    let key = |input: &str| -> Result<i64> {
        input
            .parse::<i64>()
            .ok()
            .filter(|x| *x > 0)
            .ok_or_else(|| Fault("invalid_request").into())
    };
    let idem = header(h, "idempotency-key").to_string();
    if parts.first() == Some(&"modules") {
        return modules::endpoint(
            app,
            id,
            &parts,
            post,
            uri.query().unwrap_or_default(),
            b,
            idem,
        )
        .await;
    }
    if matches!(parts.first(), Some(&"quotes" | &"orders")) || route == "balance/topups" {
        return Ok(Json(
            payment::endpoint(app, id, &parts, post, b, idem, s(&u["source"]).into()).await?,
        )
        .into_response());
    }
    match (post, parts.as_slice()) {
        (true, ["subscriptions", kid, "host"]) => {
            return Ok(
                Json(composition::bind(app, id, key(kid)?, n(&b["host_id"]), idem).await?)
                    .into_response(),
            );
        }
        (true, ["subscription-imports"]) => {
            return Ok(Json(subscriptions::import(app, id, b).await?).into_response());
        }
        (true, ["trials", oid, "activate"]) => {
            return Ok(Json(
                keys::activate(app, id, key(oid)?, idem, s(&u["source"]).into()).await?,
            )
            .into_response());
        }
        (false, ["subscriptions", kid]) => {
            return Ok(Json(keys::read(app, id, key(kid)?, "summary").await?).into_response());
        }
        (false, ["subscriptions", kid, action @ ("access" | "devices")]) => {
            return Ok(Json(keys::read(app, id, key(kid)?, action).await?).into_response());
        }
        (
            true,
            [
                "subscriptions",
                kid,
                action @ ("configure" | "replace" | "rename" | "delete"),
            ],
        ) => {
            return Ok(
                Json(keys::mutate(app, id, key(kid)?, action, b, idem).await?).into_response(),
            );
        }
        (true, ["subscriptions", kid, "devices", device, "delete"]) => {
            return Ok(Json(
                keys::mutate(
                    app,
                    id,
                    key(kid)?,
                    "device",
                    json!({"device":key(device)?}),
                    idem,
                )
                .await?,
            )
            .into_response());
        }
        _ => {}
    }
    let query: BTreeMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    let number = |key: &str, default: i64| -> Result<i64> {
        Ok(match query.get(key) {
            Some(raw) => raw.parse::<i64>().map_err(|_| Fault("invalid_request"))?,
            None => default,
        })
    };
    let (limit, offset) = (number("limit", 50)?, number("offset", 0)?);
    require(
        (1..=100).contains(&limit) && (0..=1000000).contains(&offset),
        "invalid_request",
    )?;
    let sub_id = number("subscription_id", 0)?;
    let method = route.to_owned();
    let state = app.clone();
    let v=db::run(&app.db,move|c|{
        let p:Vec<_>=method.split('/').collect();
        if post{
            return match p.as_slice(){
                ["admin","ui","preset"]=>{
                    require(state.cfg.admin_ids.contains(&n(&u["telegram_id"])),"access_denied")?;
                    let choice=s(&b["preset"]);
                    require(matches!(choice,"clear"|"friendly"|"signal"),"invalid_request")?;
                    set(c,"web_ui_preset",choice)?;
                    ui_settings(c,&state)
                },
                ["promotions",action]=>promo(c,id,action,s(&b["code"])),
                ["referrals","attribute"]=>{
                    let code=s(&b["code"]);
                    require(!code.is_empty()&&code.len()<=128&&code.bytes().all(|x|x.is_ascii_alphanumeric()),"invalid_request")?;
                    let window=setting(c,"referral_attribution_window_hours")?.parse::<i64>().unwrap_or(0);
                    if window>0&&setting(c,"referral_enabled")?=="1"{
                        c.execute("UPDATE users SET referred_by=(SELECT id FROM users WHERE referral_code=? AND id<>? AND deletion_pending=0 AND referred_by IS NULL) WHERE id=? AND referred_by IS NULL AND unixepoch(created_at)+?*3600>=unixepoch()",params![code,id,id,window])?;
                    }
                    Ok(json!({"attributed":!one(c,"SELECT referred_by FROM users WHERE id=?",[id])?["referred_by"].is_null()}))
                },
                _=>bail!(Fault("route_not_found"))
            }
        }
        let v=match p.as_slice(){
            ["bootstrap"]=>{
                let trial=offers(c,id)?.iter().any(|o|o["eligible"]==true);
                let promo=!one(c,"SELECT id FROM promo_codes WHERE is_active=1 AND (expires_at IS NULL OR datetime(expires_at)>CURRENT_TIMESTAMP) AND (activation_limit IS NULL OR usage_count<activation_limit) LIMIT 1",[])?.is_null();
                json!({"api_version":1,"auth":auth::settings(c,&state.cfg)?,"modules":modules::available(c,&state)?,"features":{"subscriptions":true,"trial":trial,"promotions":promo,"referrals":setting(c,"referral_enabled")?=="1","balance":balance_enabled(c)?,"subscription_import":true,"support_chat":false}})
            },
            ["ui","settings"]=>ui_settings(c,&state)?,
            ["admin","ui","preview"]=>bail!(Fault("access_denied")),
            ["auth","settings"]=>auth::settings(c,&state.cfg)?,
            ["auth","session"]=>json!({"account_id":id,"telegram_id":u["telegram_id"],"source":u["source"],"expires_at":u["expires_at"]}),
            ["me"]=>{
                let mut user=one(c,"SELECT id AS account_id,telegram_id,username,account_name,first_name,last_name,created_at FROM users WHERE id=?",[id])?;
                let cred=one(c,"SELECT login,recovery_email FROM account_credentials WHERE user_id=?",[id])?;
                user["credentials"]=json!({"present":!cred.is_null(),"login":cred["login"],"recovery_email":cred["recovery_email"],"telegram_recovery":!user["telegram_id"].is_null()});
                user
            },
            ["catalog"]=>catalog(c,id,sub_id,u["source"]=="site")?,
            ["trial-offers"]=>json!({"offers":offers(c,id)?}),
            ["subscriptions"]=>{
                let mut items=vec![];
                for k in rows(c,"SELECT id FROM vpn_keys WHERE user_id=? ORDER BY id DESC LIMIT ? OFFSET ?",[id,limit,offset])?{items.push(summary(c,id,n(&k["id"]))?);}
                json!({"items":items,"limit":limit,"offset":offset})
            },
            ["subscriptions",key]=>summary(c,id,key.parse().unwrap_or(0))?,
            ["subscriptions",key,"history"]=>{
                let kid=key.parse().unwrap_or(0);
                owned(c,id,kid)?;
                let items=rows(c,"SELECT order_id AS id,'payment' AS kind,purpose AS action,payment_type AS source,status,payable_amount_minor,base_currency AS currency,period_days AS delta_days,NULL AS expires_before,NULL AS expires_after,created_at FROM payments WHERE user_id=? AND vpn_key_id=? UNION ALL SELECT CAST(id AS TEXT),'key_operation',operation_type,source,'completed',NULL,NULL,delta_days,expires_before,expires_after,created_at FROM key_operation_log WHERE user_id=? AND vpn_key_id=? ORDER BY created_at DESC,kind,id DESC LIMIT ? OFFSET ?",[id,kid,id,kid,limit,offset])?;
                json!({"items":items,"limit":limit,"offset":offset})
            },
            ["subscriptions",key,"host-candidates"]=>{
                let hosts=composition::candidates(c,id,key.parse().unwrap_or(0))?;
                json!({"hosts":hosts})
            },
            ["key-operations",op]=>{
                let item=one(c,"SELECT id AS operation_id,kind,json_extract(request_json,'$.inputs.key_id') AS key_id,result_json FROM account_operations WHERE user_id=? AND id=? AND kind LIKE 'key.%'",params![id,op])?;
                require(!item.is_null(),"not_found")?;
                let result=serde_json::from_str::<Value>(s(&item["result_json"])).unwrap_or_default();
                json!({"operation_id":op,"kind":item["kind"],"key_id":item["key_id"],"state":if result.is_null(){"pending"}else{result["state"].as_str().unwrap_or("completed")},"result":result})
            },
            ["payments"]=>json!({"limit":limit,"offset":offset,"items":rows(c,"SELECT order_id,purpose,status,payment_type,base_currency,nominal_amount_minor,payable_amount_minor,balance_deduct_minor,vpn_key_id,period_days,created_at,paid_at FROM payments WHERE user_id=? ORDER BY id DESC LIMIT ? OFFSET ?",[id,limit,offset])?}),
            ["balance"]=>json!({"limit":limit,"offset":offset,"amount_minor":n(&one(c,"SELECT personal_balance FROM users WHERE id=?",[id])?["personal_balance"]),"currency":setting(c,"base_currency")?,"spending_enabled":balance_enabled(c)?,"history":rows(c,"SELECT id,operation_type,delta_minor,currency,balance_before,balance_after,reason,created_at FROM balance_operations WHERE user_id=? ORDER BY id DESC LIMIT ? OFFSET ?",[id,limit,offset])?}),
            ["referrals"]=>referrals(c,id,&state.origin)?,
            ["help"]=>{
                let page=one(c,"SELECT coalesce(text_custom,text_default) AS text,coalesce(buttons_custom,buttons_default) AS buttons FROM pages WHERE page_key='help'",[])?;
                let domain=setting(c,"telegram_link_domain")?;
                let mut links=vec![];
                for item in serde_json::from_str::<Vec<Value>>(s(&page["buttons"])).unwrap_or_default(){
                    let url=s(&item["action_value"]).replace("%telegram_link_domain%",&domain);
                    if item["action_type"]=="url"&&item["is_hidden"]!=true&&url::Url::parse(&url).is_ok_and(|v|v.scheme()=="https"&&v.username().is_empty()&&v.password().is_none()){
                        links.push(json!({"label":item["label"],"url":url}));
                    }
                }
                json!({"content_html":clean(&s(&page["text"]).replace("%telegram_link_domain%",&domain)),"links":links})
            },
            _=>bail!(Fault("route_not_found"))
        };
        Ok(v)
    }).await?;
    Ok(Json(v).into_response())
}
fn clean(text: &str) -> String {
    let mut out = html(text);
    for tag in [
        "b",
        "i",
        "u",
        "s",
        "em",
        "strong",
        "code",
        "pre",
        "blockquote",
        "br",
    ] {
        out = out
            .replace(&format!("&lt;{tag}&gt;"), &format!("<{tag}>"))
            .replace(&format!("&lt;/{tag}&gt;"), &format!("</{tag}>"));
    }
    out
}
fn ui_settings(c: &Connection, app: &App) -> Result<Value> {
    let p = app.profile.read().map_err(|_| Fault("internal_error"))?;
    let sync = setting(c, "web_ui_sync_interval_seconds")?
        .parse::<u64>()
        .ok()
        .filter(|x| (30..=86400).contains(x))
        .unwrap_or(300);
    let preset = setting(c, "web_ui_preset")?;
    Ok(
        json!({"title":p.name,"logo":p.logo,"language":setting(c,"installation_language")?,"preset":if matches!(preset.as_str(),"signal"|"friendly"){&preset}else{"clear"},"theme":if setting(c,"web_ui_theme")?=="dark"{"dark"}else{"light"},"sync_interval_seconds":sync}),
    )
}
pub fn balance_enabled(c: &Connection) -> Result<bool> {
    Ok(setting(c, "referral_enabled")? == "1" && setting(c, "referral_reward_type")? == "balance")
}
fn referrals(c: &Connection, id: i64, origin: &str) -> Result<Value> {
    if setting(c, "referral_enabled")? != "1" {
        return Ok(json!({"enabled":false}));
    }
    let row = one(
        c,
        "SELECT referral_code,referral_coefficient FROM users WHERE id=?",
        [id],
    )?;
    let code = s(&row["referral_code"]);
    let bot = setting(c, "web_bot_username")?;
    let stats = rows(
        c,
        "SELECT level,count(*) AS count,sum(total_payments_count>0) AS paying_count,sum(total_reward_cents) AS total_reward_cents,sum(total_reward_minor) AS total_reward_minor,reward_currency,sum(total_reward_days) AS total_reward_days FROM referral_stats WHERE referrer_id=? GROUP BY level ORDER BY level",
        [id],
    )?;
    Ok(
        json!({"enabled":true,"code":code,"coefficient":row["referral_coefficient"],"conditions_html":clean(&setting(c,"referral_conditions_text")?),"reward_type":setting(c,"referral_reward_type")?,"levels":rows(c,"SELECT level_number,percent,enabled FROM referral_levels ORDER BY level_number",[])?,"statistics":stats,"telegram_url":(!bot.is_empty()).then(||format!("https://{}/{bot}?start=ref_{code}",setting(c,"telegram_link_domain").unwrap_or_default())),"site_url":(!origin.is_empty()).then(||format!("{origin}/?ref={code}"))}),
    )
}
pub fn promo(c: &Connection, id: i64, action: &str, code: &str) -> Result<Value> {
    if action == "clear" {
        c.execute(
            "UPDATE users SET active_promo_code_id=NULL WHERE id=?",
            [id],
        )?;
        return Ok(json!({"ok":true}));
    }
    require(matches!(action, "check" | "activate"), "invalid_request")?;
    let mut p = one(
        c,
        "SELECT id,code,type,discount_percent,expires_at FROM promo_codes WHERE code=? COLLATE NOCASE AND is_active=1 AND (issued_to_user_id IS NULL OR issued_to_user_id=?) AND (activation_limit IS NULL OR usage_count+(SELECT count(*) FROM promo_redemptions r WHERE r.promo_code_id=promo_codes.id AND r.status='reserved')<activation_limit) AND NOT EXISTS(SELECT 1 FROM promo_redemptions r WHERE r.promo_code_id=promo_codes.id AND r.user_id=?2 AND r.status IN ('reserved','applied')) AND (expires_at IS NULL OR datetime(expires_at)>CURRENT_TIMESTAMP)",
        params![code.trim(), id],
    )?;
    if p.is_null() {
        return Ok(json!({"ok":false,"reason":"promo_invalid"}));
    }
    if action == "activate" {
        c.execute(
            "UPDATE users SET active_promo_code_id=? WHERE id=?",
            [n(&p["id"]), id],
        )?;
    }
    p.as_object_mut().unwrap().remove("id");
    Ok(json!({"ok":true,"promo":p}))
}
pub fn offers(c: &Connection, uid: i64) -> Result<Vec<Value>> {
    let scope = setting(c, "trial_usage_scope")?;
    let mut items = vec![];
    for offer in rows(
        c,
        "SELECT o.id AS offer_id,o.tariff_id,o.is_primary,o.is_enabled,o.created_at,o.updated_at,t.id AS resolved_tariff_id,t.name AS tariff_name,t.duration_days,t.traffic_limit_gb,t.max_ips,t.is_active AS tariff_is_active,t.system_type,t.group_id,g.name AS group_name FROM trial_offers o LEFT JOIN tariffs t ON t.id=o.tariff_id AND t.is_deleted=0 LEFT JOIN tariff_groups g ON g.id=t.group_id WHERE o.is_enabled=1 ORDER BY o.is_primary DESC,o.id",
        [],
    )? {
        let used = one(
            c,
            "SELECT legacy_global_block FROM trial_activations WHERE user_id=? AND (legacy_global_block=1 OR ?='once_per_user' OR group_id=?) ORDER BY legacy_global_block DESC LIMIT 1",
            params![uid, scope, n(&offer["group_id"])],
        )?;
        let reason = if offer["group_id"].is_null() {
            Some("tariff_unavailable")
        } else if !offer["system_type"].is_null() {
            Some("system_tariff_forbidden")
        } else if used.is_null() {
            None
        } else if used["legacy_global_block"] == 1 {
            Some("legacy_trial_used")
        } else if scope == "once_per_user" {
            Some("trial_used")
        } else {
            Some("group_trial_used")
        };
        items.push(json!({"offer":offer,"eligible":reason.is_none(),"reason":reason,"scope":scope}))
    }
    Ok(items)
}
pub fn owned(c: &Connection, uid: i64, kid: i64) -> Result<Value> {
    let v = one(
        c,
        "SELECT k.*,(SELECT is_banned FROM users WHERE id=k.user_id) AS is_banned,(SELECT carried FROM rust_traffic_offsets o WHERE o.key_id=k.id AND o.sub_id=k.sub_id) AS carried,s.name AS server_name,s.panel_version,coalesce(json_extract(e.tariff_json,'$.name'),t.name) AS tariff_name,coalesce(json_extract(e.tariff_json,'$.group_id'),t.group_id) AS group_id,coalesce(json_extract(e.tariff_json,'$.max_ips'),t.max_ips) AS max_ips,coalesce(json_extract(e.tariff_json,'$.traffic_limit_gb'),t.traffic_limit_gb) AS traffic_limit_gb,unixepoch(k.expires_at) AS deadline FROM vpn_keys k LEFT JOIN servers s ON s.id=k.server_id LEFT JOIN tariffs t ON t.id=k.tariff_id LEFT JOIN key_entitlements e ON e.key_id=k.id WHERE k.user_id=? AND k.id=?",
        [uid, kid],
    )?;
    require(!v.is_null(), "subscription_not_found")?;
    Ok(v)
}
pub fn servers(c: &Connection, group: i64) -> Result<Vec<Value>> {
    rows(
        c,
        "SELECT s.id,s.name FROM servers s JOIN server_groups g ON g.server_id=s.id WHERE s.is_active=1 AND g.group_id=? AND (s.selected_inbound_ids IS NULL OR json_array_length(s.selected_inbound_ids)>0) ORDER BY s.id",
        [group],
    )
}
pub fn summary(c: &Connection, id: i64, kid: i64) -> Result<Value> {
    let k = owned(c, id, kid)?;
    let configured =
        n(&k["server_id"]) > 0 && !s(&k["sub_id"]).is_empty() && !s(&k["panel_email"]).is_empty();
    let delayed = n(&k["first_use_duration_ms"]) > 0;
    let exhausted = n(&k["traffic_limit"]) > 0 && n(&k["traffic_used"]) >= n(&k["traffic_limit"]);
    let expiry = n(&k["panel_term_expiry_ms"]);
    let expired = k["deadline"].as_i64().is_some_and(|x| x <= now());
    let state = if delayed {
        if !configured {
            "awaiting_first_use"
        } else if n(&k["panel_term_checked_at"]) < now() - 360
            || expiry == 0
            || k["panel_term_enabled"].is_null()
        {
            "state_unavailable"
        } else if expiry > 0 && expiry <= now() * 1000 {
            "expired"
        } else if k["panel_term_enabled"] == 0 {
            "disabled"
        } else if expiry < 0 {
            "awaiting_first_use"
        } else {
            "active"
        }
    } else if !configured {
        "unconfigured"
    } else if exhausted {
        "exhausted"
    } else if expired {
        "expired"
    } else {
        "active"
    };
    let deadline = if delayed {
        if expiry > 0 && state != "state_unavailable" {
            json!(
                chrono::DateTime::from_timestamp_millis(expiry)
                    .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, false))
            )
        } else {
            Value::Null
        }
    } else {
        k["expires_at"].clone()
    };
    let pending = rows(
        c,
        "SELECT id,kind,created_at FROM account_operations WHERE user_id=? AND kind LIKE 'key.%' AND result_json IS NULL AND json_extract(request_json,'$.inputs.key_id')=?",
        [id, kid],
    )?;
    let rename_pending = !one(
        c,
        "SELECT id FROM panel_identity_renames WHERE key_id=? AND state!='done'",
        [kid],
    )?
    .is_null();
    let resetting = !one(
        c,
        "SELECT 1 FROM rust_key_sync WHERE key_id=? AND reset_stage!=''",
        [kid],
    )?
    .is_null();
    let mut actions = json!({});
    let active = if delayed {
        !matches!(state, "expired" | "disabled")
    } else {
        !expired
    };
    for (name, ok) in [
        ("rename.start", true),
        ("renew.start", !delayed),
        ("delete", !active),
        ("configure.start", !configured && active && !exhausted),
        (
            "replace.start",
            configured && state == "active" && !exhausted,
        ),
    ] {
        let reason = if !ok {
            Some("action_unavailable")
        } else if !pending.is_empty() || rename_pending || resetting {
            Some("operation_pending")
        } else {
            None
        };
        actions[format!("key.{name}")] = json!({"allowed":reason.is_none(),"reason":reason});
    }
    let known = !k["traffic_updated_at"].is_null();
    let devices = configured
        && setting(c, "device_limit_mode")? == "hwid"
        && version(s(&k["panel_version"])) >= [3, 7, 0];
    Ok(
        json!({"id":kid,"name":k["custom_name"],"tariff_id":k["tariff_id"],"tariff_name":k["tariff_name"],"server_id":k["server_id"],"server_name":k["server_name"],"expires_at":deadline,"first_use_duration_ms":k["first_use_duration_ms"],"created_at":k["created_at"],"state":state,"access_status":if configured{"ready"}else{"unconfigured"},"traffic":{"used_bytes":k["traffic_used"],"limit_bytes":k["traffic_limit"],"known":known,"updated_at":k["traffic_updated_at"],"source":if known{"panel"}else{"unknown"}},"devices_available":devices,"actions":actions,"pending_operations":pending,"servers":servers(c,n(&k["group_id"]))?}),
    )
}
pub fn version(raw: &str) -> [u32; 3] {
    let mut it = raw
        .trim_start_matches('v')
        .split('.')
        .map(|x| x.parse().unwrap_or(0));
    std::array::from_fn(|_| it.next().unwrap_or(0))
}
pub fn catalog(c: &Connection, id: i64, key: i64, site: bool) -> Result<Value> {
    let group = if key > 0 {
        let k = owned(c, id, key)?;
        require(k["first_use_duration_ms"].is_null(), "action_unavailable")?;
        n(&k["group_id"])
    } else {
        0
    };
    let mut items = rows(
        c,
        "SELECT id,name,description,group_id,duration_days,coalesce(duration_value,duration_days) AS duration_value,duration_unit,CASE WHEN duration_unit='hour' THEN 'first_use' ELSE activation_mode END AS activation_mode,traffic_limit_gb,max_ips,sale_currency,sale_price_minor,price_minor AS nominal_amount_minor FROM tariffs WHERE system_type IS NULL AND is_deleted=0 AND is_active=1 AND is_visible=1 AND (?=0 OR group_id=?) ORDER BY display_order,id",
        [group, group],
    )?;
    for t in &mut items {
        t["base_currency"] = setting(c, "base_currency")?.into();
        t["payable_amount_minor"] = json!(payment::discounted(
            n(&t["nominal_amount_minor"]),
            payment::discount(c, id)?
        )?);
        let methods = payment::methods(c, site, false)?;
        t["available"] = json!(!methods.is_empty());
        t["reason"] = json!(methods.is_empty().then_some("payment_method_unavailable"));
        t["payment_methods"] = json!(methods);
    }
    Ok(
        json!({"purpose":if key==0{"key_purchase"}else{"key_renewal"},"subscription_id":(key>0).then_some(key),"groups":rows(c,"SELECT id,name FROM tariff_groups ORDER BY sort_order,id",[])?,"tariffs":items}),
    )
}
