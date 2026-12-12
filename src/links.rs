use crate::*;
const LINK: &str = "link_invalid";
fn bot_id(app: &App) -> Result<i64> {
    Ok(app
        .cfg
        .bot_token
        .split(':')
        .next()
        .and_then(|x| x.parse().ok())
        .filter(|v| *v > 0)
        .ok_or(Fault("link_unavailable"))?)
}
fn request(c: &Connection, bot: i64, hash: &str, telegram: bool) -> Result<Value> {
    let field = if telegram {
        "telegram_reference_hash"
    } else {
        "token_hash"
    };
    let r = one(
        c,
        &format!(
            "SELECT * FROM account_link_requests WHERE {field}=? AND bot_id=? AND state IN ('pending','confirmed') AND expires_at>unixepoch()"
        ),
        params![hash, bot],
    )?;
    require(!r.is_null(), LINK)?;
    let owner = auth::session(c, s(&r["session_hash"]))?;
    require(
        !owner.is_null() && owner["telegram_id"].is_null() && owner["user_id"] == r["user_id"],
        LINK,
    )?;
    Ok(r)
}
fn target(c: &Connection, chat: i64) -> Result<Value> {
    let user = one(
        c,
        "SELECT u.*,coalesce(v.version,0) AS version FROM users u LEFT JOIN account_credentials v ON u.id=v.user_id WHERE u.telegram_id=?",
        [chat],
    )?;
    require(
        user.is_null()
            || user["is_banned"] == 0
                && user["deletion_pending"] == 0
                && user["merged_into_user_id"].is_null(),
        "access_denied",
    )?;
    Ok(user)
}
pub async fn telegram(app: &App, actor: Value, cmd: &str) -> Result<Value> {
    let mut args = cmd.split(':').skip(1);
    let act = args.next().unwrap_or("").to_owned();
    let reference = args.next().unwrap_or("").to_owned();
    require(reference.len() == 32, LINK)?;
    let bot = bot_id(app)?;
    let runtime = app.clone();
    db::run(&app.db,move|c|{
        let r=request(c,bot,&digest(&reference),true)?;
        let tg=n(&actor["id"]);
        let dest=target(c,tg)?;
        require(r["telegram_id"].is_null()||r["telegram_id"]==tg,"link_conflict")?;
        let seed=&runtime.seed;
        let mut kb=vec![];
        let text=match act.as_str(){
            "confirm"=>{
                c.execute("UPDATE account_link_requests SET telegram_id=?,telegram_username=?,telegram_first_name=?,telegram_last_name=?,telegram_confirmed_at=unixepoch(),state='confirmed',target_user_id=?,target_credential_version=? WHERE token_hash=?",params![tg,actor["username"].as_str(),actor["first_name"].as_str(),actor["last_name"].as_str(),dest["id"].as_i64(),dest["version"].as_i64(),s(&r["token_hash"])])?;
                s(&seed["ui.account.link.confirmed"]).to_owned()
            },
            "cancel"=>{
                c.execute("DELETE FROM account_link_requests WHERE token_hash=?",[s(&r["token_hash"])])?;
                s(&seed["ui.account.link.cancelled"]).to_owned()
            },
            "inspect"=>{
                kb.push(vec![telegram::btn(s(&seed["ui.account.link.button.confirm"]),&format!("link:confirm:{reference}")),telegram::btn(s(&seed["ui.account.link.button.cancel"]),&format!("link:cancel:{reference}"))]);
                if dest.is_null(){s(&seed["ui.account.link.prompt"]).replace("%account_id%",&r["user_id"].to_string())}
                else{s(&seed["account_link.merge_prompt"]).replace("%target_account_id%",&dest["id"].to_string())}
            },
            _=>bail!(Fault(LINK))
        };
        Ok(telegram::page(&text,kb))
    }).await
}
fn merge(c: &Connection, src: i64, dst: i64) -> Result<()> {
    let old = one(
        c,
        "SELECT * FROM users WHERE id=? AND telegram_id IS NULL",
        [src],
    )?;
    let target = one(
        c,
        "SELECT * FROM users WHERE id=? AND telegram_id IS NOT NULL",
        [dst],
    )?;
    require(
        !old.is_null() && !target.is_null() && src != dst,
        "link_conflict",
    )?;
    let ver = n(&one(
        c,
        "SELECT max(version) AS version FROM account_credentials WHERE user_id IN (?,?)",
        [src, dst],
    )?["version"])
        + 1;
    require(
        !one(
            c,
            "SELECT 1 FROM account_credentials WHERE user_id=?",
            [src],
        )?
        .is_null(),
        "link_conflict",
    )?;
    c.execute("DELETE FROM account_credentials WHERE user_id=?", [dst])?;
    c.execute(
        "UPDATE account_credentials SET user_id=?,version=?,updated_at=unixepoch() WHERE user_id=?",
        [dst, ver, src],
    )?;
    for table in [
        "vpn_keys",
        "payments",
        "support_threads",
        "promo_link_visits",
        "promo_redemptions",
        "semantic_action_contexts",
        "payment_offers",
        "extension_scheduled_tasks",
        "panel_identity_renames",
        "module_uploads",
        "module_webhook_bindings",
        "server_capacity_reservations",
        "trial_activations",
        "lapsed_coupon_deliveries",
        "account_operations",
        "balance_operations",
        "key_operation_log",
    ] {
        c.execute(
            &format!("UPDATE {table} SET user_id=? WHERE user_id=?"),
            [dst, src],
        )
        .map_err(|_| Fault("link_conflict"))?;
    }
    for (table, col) in [
        ("promo_codes", "issued_to_user_id"),
        ("referral_stats", "referrer_id"),
        ("referral_stats", "referral_id"),
        ("payment_referral_effects", "referrer_id"),
        ("payment_referral_effects", "payer_id"),
    ] {
        c.execute(
            &format!("UPDATE {table} SET {col}=? WHERE {col}=?"),
            [dst, src],
        )
        .map_err(|_| Fault("link_conflict"))?;
    }
    let before = n(&target["personal_balance"]);
    let amount = n(&old["personal_balance"]);
    let after = before.checked_add(amount).ok_or(Fault("link_conflict"))?;
    c.execute(
        "UPDATE users SET referred_by=? WHERE referred_by=? AND id<>?",
        [dst, src, dst],
    )?;
    let parent = target["referred_by"]
        .as_i64()
        .or(old["referred_by"].as_i64())
        .filter(|x| *x != src && *x != dst);
    c.execute("UPDATE users SET personal_balance=?,used_trial=max(used_trial,?),last_key_number=max(last_key_number,?),referred_by=?,active_promo_code_id=coalesce(active_promo_code_id,?) WHERE id=?",params![after,n(&old["used_trial"]),n(&old["last_key_number"]),parent,old["active_promo_code_id"].as_i64(),dst])?;
    c.execute("UPDATE users SET merged_into_user_id=?,personal_balance=0,referral_code=NULL,referred_by=NULL,active_promo_code_id=NULL,username=NULL,first_name=NULL,last_name=NULL WHERE id=?",[dst,src])?;
    c.execute("INSERT INTO balance_operations(user_id,operation_type,delta_cents,delta_minor,currency,balance_before,balance_after,source,reason,reference_type,reference_id) VALUES(?,'credit',?,?,?,?,?,'account_merge',(SELECT coalesce(text_custom,text_default) FROM user_ui_texts WHERE text_key='account.merge.balance_reason'),'account_merge',?)",params![dst,amount,amount,setting(c,"base_currency")?,before,after,src.to_string()])?;
    Ok(())
}
pub async fn web(app: &App, route: &str, u: Value, b: Value) -> Result<Response> {
    let bot = bot_id(app)?;
    let route = route.to_owned();
    db::run(&app.db,move|c|{
        let tx=c.transaction()?;
        let uid=n(&u["user_id"]);
        let session=s(&u["token_hash"]);
        require(uid>0&&!auth::session(&tx,session)?.is_null()&&u["telegram_id"].is_null(),"access_denied")?;
        if route=="account/telegram/link"{
            require(setting(&tx,"web_bot_id")?==bot.to_string(),"link_unavailable")?;
            let botname=setting(&tx,"web_bot_username")?;
            let domain=setting(&tx,"telegram_link_domain")?;
            let public=token(24);let private=token(24);
            let count:i64=tx.query_row("SELECT count(*) FROM account_link_requests WHERE user_id=? AND created_at>unixepoch()-600",[uid],|r|r.get(0))?;
            require(count<10,"rate_limited")?;
            tx.execute("INSERT INTO account_link_requests(token_hash,session_hash,user_id,bot_id,created_at,expires_at,telegram_reference_hash) VALUES(?,?,?,?,unixepoch(),unixepoch()+600,?)",params![digest(&public),session,uid,bot,digest(&private)])?;
            tx.commit()?;
            return Ok(Json(json!({"token":public,"telegram_url":format!("https://{domain}/{botname}?start=link_{private}"),"expires_at":now()+600})).into_response())
        }
        let hash=digest(s(&b["token"]));
        let r=request(&tx,bot,&hash,false)?;
        require(r["session_hash"]==session,LINK)?;
        let tg=n(&r["telegram_id"]);
        let dst=target(&tx,tg)?;
        let owner=dst["id"].as_i64().unwrap_or(uid);
        if route=="account/telegram/link/status"{
            return Ok(Json(json!({"state":r["state"],"expires_at":r["expires_at"],"telegram_id":r["telegram_id"],"username":r["telegram_username"],"first_name":r["telegram_first_name"],"last_name":r["telegram_last_name"],"account_id":uid,"target_account_id":owner,"phone":null,"merge":owner!=uid})).into_response())
        }
        require(route=="account/telegram/link/finish"&&r["state"]=="confirmed"&&b["telegram_id"]==tg&&tg>0,LINK)?;
        require(r["target_user_id"]==dst["id"]&&r["target_credential_version"]==dst["version"],"credentials_changed")?;
        require(one(&tx,"SELECT 1 FROM account_operations WHERE user_id IN (?,?) AND result_json IS NULL LIMIT 1",[uid,owner])?.is_null(),"operation_pending")?;
        if uid!=owner{merge(&tx,uid,owner)?;}
        else{tx.execute("UPDATE users SET telegram_id=?,username=?,first_name=?,last_name=? WHERE id=? AND telegram_id IS NULL",params![tg,r["telegram_username"].as_str(),r["telegram_first_name"].as_str(),r["telegram_last_name"].as_str(),uid])?;}
        identity::queue(&tx,owner)?;
        tx.execute("UPDATE account_sessions SET revoked_at=unixepoch() WHERE user_id IN (?,?)",[uid,owner])?;
        tx.execute("DELETE FROM account_email_tokens WHERE user_id IN (?,?)",[uid,owner])?;
        tx.execute("DELETE FROM auth_challenges WHERE user_id IN (?,?)",[uid,owner])?;
        tx.execute("UPDATE account_link_requests SET state='completed',completed_at=unixepoch() WHERE token_hash=?",[hash])?;
        let version=n(&one(&tx,"SELECT version FROM account_credentials WHERE user_id=?",[owner])?["version"]);
        let result=auth::issue(&tx,owner,version,"site","linked",None)?;
        tx.commit()?;Ok(result)
    }).await
}
