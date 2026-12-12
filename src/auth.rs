use crate::*;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use hmac::{Hmac, Mac};
use std::collections::BTreeMap;
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

const COOKIE: &str = "__Host-yadreno_session";
const CSRF: &str = "__Host-yadreno_csrf";
const BROWSER: &str = "__Host-yadreno_telegram_login";
const TTL: i64 = 604800;
const AUTH: &str = "authentication_failed";
const TG: &str = "telegram_authentication_failed";
static WAIT: Semaphore = Semaphore::const_new(8);
static WORK: Semaphore = Semaphore::const_new(2);

async fn password(text: &str, encoded: Option<String>) -> Result<String> {
    let verify = encoded.is_some();
    let count = text.chars().count();
    require(
        if verify {
            count <= 128
        } else {
            (12..=128).contains(&count)
        },
        "password_invalid",
    )?;
    let text = text.to_string();
    let wait = WAIT
        .try_acquire()
        .map_err(|_| Fault("authentication_busy"))?;
    let permit = WORK.acquire().await?;
    tokio::task::spawn_blocking(move || {
        let _hold = (wait, permit);
        let a = Argon2::default();
        if let Some(raw) = encoded {
            if raw.is_empty() {
                let _ = a.hash_password(
                    text.as_bytes(),
                    &SaltString::generate(&mut rand::rngs::OsRng),
                );
                bail!(Fault(AUTH))
            }
            let ph = PasswordHash::new(&raw).map_err(|_| Fault(AUTH))?;
            a.verify_password(text.as_bytes(), &ph)
                .map_err(|_| Fault(AUTH))?;
            Ok(String::new())
        } else {
            Ok(a.hash_password(
                text.as_bytes(),
                &SaltString::generate(&mut rand::rngs::OsRng),
            )
            .map_err(|_| Fault("authentication_busy"))?
            .to_string())
        }
    })
    .await?
}
fn cookie<'a>(h: &'a HeaderMap, name: &str) -> &'a str {
    header(h, "cookie")
        .split(';')
        .filter_map(|x| x.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map_or("", |(_, v)| v)
}
fn response(v: Value, cookies: &[(&str, &str, i64)]) -> Response {
    let mut res = Json(v).into_response();
    for (name, value, age) in cookies {
        let extra = if *name == CSRF { "" } else { "; HttpOnly" };
        res.headers_mut().append(
            "set-cookie",
            format!("{name}={value}; Path=/; Max-Age={age}; Secure; SameSite=Lax{extra}")
                .parse()
                .unwrap(),
        );
    }
    res
}
pub fn session(c: &Connection, hash: &str) -> Result<Value> {
    one(
        c,
        "SELECT a.*,u.telegram_id FROM account_sessions a JOIN users u ON a.user_id=u.id LEFT JOIN account_credentials v ON v.user_id=u.id WHERE a.token_hash=? AND a.revoked_at IS NULL AND a.expires_at>unixepoch() AND a.credential_version=coalesce(v.version,0) AND u.is_banned=0 AND u.deletion_pending=0 AND u.merged_into_user_id IS NULL",
        [hash],
    )
}
pub async fn current(app: &App, h: &HeaderMap, post: bool) -> Result<Value> {
    let raw = cookie(h, COOKIE);
    if !(32..=128).contains(&raw.len()) {
        return Ok(Value::Null);
    }
    let hash = digest(raw);
    let u = db::run(&app.db, move |c| {
        let current=session(c,&hash)?;
        if let Some(id)=current["user_id"].as_i64(){
            c.execute("UPDATE users SET last_activity_at=unixepoch() WHERE id=? AND coalesce(last_activity_at,0)<unixepoch()-60",[id])?;
        }
        Ok(current)
    }).await?;
    if post && !u.is_null() {
        require(
            bool::from(
                s(&u["csrf_hash"])
                    .as_bytes()
                    .ct_eq(digest(header(h, "x-csrf-token")).as_bytes()),
            ),
            "csrf_failed",
        )?;
    }
    Ok(u)
}
pub fn issue(
    c: &Connection,
    id: i64,
    version: i64,
    source: &str,
    method: &str,
    code: Option<String>,
) -> Result<Response> {
    let u = one(
        c,
        "SELECT telegram_id FROM users u LEFT JOIN account_credentials a ON a.user_id=u.id WHERE u.id=? AND coalesce(a.version,0)=? AND u.deletion_pending=0 AND is_banned=0 AND merged_into_user_id IS NULL",
        [id, version],
    )?;
    require(!u.is_null(), AUTH)?;
    let (secret, csrf, expires) = (token(32), token(32), now() + TTL);
    c.execute("INSERT INTO account_sessions(token_hash,csrf_hash,user_id,source,credential_version,created_at,authenticated_at,expires_at,authentication_method) VALUES(?,?,?,?,?,unixepoch(),unixepoch(),?,?)",params![digest(&secret),digest(&csrf),id,source,version,expires,if method=="linked"{"password"}else{method}])?;
    c.execute(
        "UPDATE users SET last_activity_at=unixepoch() WHERE id=?",
        [id],
    )?;
    let mut v = json!({"account_id":id,"telegram_id":u["telegram_id"],"csrf":csrf,"expires_at":expires,"source":source});
    if let Some(code) = code {
        v["recovery_code"] = code.into();
    }
    if method == "linked" {
        v = json!({"account_id":id,"telegram_id":u["telegram_id"],"pending_renames":0,"session":v});
    }
    Ok(response(
        v,
        &[(COOKIE, &secret, TTL), (CSRF, &csrf, TTL), (BROWSER, "", 0)],
    ))
}
fn limit(c: &Connection, kind: &str, ip: &str, id: &str) -> Result<()> {
    let (ips, accounts, window) = if matches!(
        kind,
        "auth/register" | "auth/email/request" | "account/recovery/email"
    ) {
        (5, 5, 600)
    } else {
        (24, 8, 300)
    };
    for (suffix, cap, seconds) in [
        ("global".into(), 240, 60),
        (format!("ip:{}", digest(ip)), ips, window),
        (
            format!("account:{}", digest(id.to_lowercase())),
            accounts,
            window,
        ),
    ] {
        if suffix.starts_with("account:") && id.is_empty() {
            continue;
        }
        let used:i64=c.query_row("INSERT INTO auth_rate_limits VALUES(?,unixepoch(),1) ON CONFLICT(bucket) DO UPDATE SET count=CASE WHEN window_start+?<=unixepoch() THEN 1 ELSE count+1 END, window_start=CASE WHEN window_start+?<=unixepoch() THEN unixepoch() ELSE window_start END RETURNING count",params![format!("{kind}:{suffix}"),seconds,seconds],|r|r.get(0))?;
        require(used <= cap, "rate_limited")?;
    }
    Ok(())
}
pub fn settings(c: &Connection, config: &config::Config) -> Result<Value> {
    Ok(
        json!({"telegram_login_available":setting(c,"web_telegram_login_enabled")?=="1"&&config.bot_token.contains(':'),"email_recovery_available":setting(c,"web_recovery_email_enabled")?=="1"&&config.smtp.is_some(),"password_recovery_available":true}),
    )
}
fn validate_login(s: &str) -> Result<()> {
    require(
        (3..=32).contains(&s.len())
            && s.bytes()
                .all(|x| x.is_ascii_alphanumeric() || x == b'-' || x == b'_'),
        "login_invalid",
    )
}
fn mini(input: &str, bot: &str) -> Result<Value> {
    require(!bot.is_empty() && input.len() <= 8192, TG)?;
    let mut fields = BTreeMap::new();
    for (k, v) in url::form_urlencoded::parse(input.as_bytes()) {
        require(fields.insert(k.into_owned(), v.into_owned()).is_none(), TG)?;
    }
    let sig = hex::decode(fields.remove("hash").unwrap_or_default()).map_err(|_| Fault(TG))?;
    let data = fields
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut seed = Hmac::<Sha256>::new_from_slice(b"WebAppData")?;
    seed.update(bot.as_bytes());
    let mut mac = Hmac::<Sha256>::new_from_slice(&seed.finalize().into_bytes())?;
    mac.update(data.as_bytes());
    mac.verify_slice(&sig).map_err(|_| Fault(TG))?;
    let ts = fields
        .get("auth_date")
        .and_then(|v| v.parse::<i64>().ok())
        .ok_or(Fault(TG))?;
    require((now() - 300..=now() + 30).contains(&ts), TG)?;
    let u: Value =
        serde_json::from_str(fields.get("user").ok_or(Fault(TG))?).map_err(|_| Fault(TG))?;
    require((1..(1i64 << 52)).contains(&n(&u["id"])), TG)?;
    Ok(u)
}
async fn oidc(app: &App, raw: &str, client: i64) -> Result<Value> {
    use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
    require(raw.len() <= 16384, TG)?;
    let header = decode_header(raw).map_err(|_| Fault(TG))?;
    require(header.alg == Algorithm::RS256, TG)?;
    let kid = header.kid.ok_or(Fault(TG))?;
    let mut v = Validation::new(Algorithm::RS256);
    v.set_audience(&[client.to_string()]);
    v.set_issuer(&["https://oauth.telegram.org"]);
    v.set_required_spec_claims(&["exp", "aud", "iss"]);
    v.leeway = 0;
    for base in &app.cfg.telegram_oauth {
        let Ok(res) = app
            .http
            .get(format!(
                "{}/.well-known/jwks.json",
                base.trim_end_matches('/')
            ))
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await
        else {
            continue;
        };
        let Ok(keys) = res.json::<JwkSet>().await else {
            continue;
        };
        let key =
            DecodingKey::from_jwk(keys.find(&kid).ok_or(Fault(TG))?).map_err(|_| Fault(TG))?;
        let data = decode::<Value>(raw, &key, &v)
            .map_err(|_| Fault(TG))?
            .claims;
        let id = data["id"]
            .as_i64()
            .or_else(|| s(&data["id"]).parse().ok())
            .ok_or(Fault(TG))?;
        require(
            (1..1i64 << 52).contains(&id)
                && s(&data["nonce"]).len() == 43
                && (1..=now() + 30).contains(&n(&data["iat"])),
            TG,
        )?;
        return Ok(
            json!({"id":id,"username":data["preferred_username"],"first_name":data.get("given_name").unwrap_or(&data["name"]),"last_name":data["family_name"],"nonce":data["nonce"]}),
        );
    }
    bail!(Fault("temporarily_unavailable"))
}
fn fresh(u: &Value) -> Result<()> {
    require(
        u["authentication_method"] == "telegram"
            && n(&u["telegram_id"]) > 0
            && n(&u["authenticated_at"]) >= now() - 300,
        "reauthentication_required",
    )
}
fn invalidate(c: &Connection, id: i64) -> Result<()> {
    c.execute(
        "UPDATE account_sessions SET revoked_at=unixepoch() WHERE user_id=? AND revoked_at IS NULL",
        [id],
    )?;
    c.execute("DELETE FROM account_email_tokens WHERE user_id=?", [id])?;
    c.execute(
        "DELETE FROM account_link_requests WHERE user_id=? AND state<>'completed'",
        [id],
    )?;
    Ok(())
}
pub async fn handle(app: &App, route: &str, h: &HeaderMap, u: Value, b: Value) -> Result<Response> {
    let user = n(&u["user_id"]);
    let public = matches!(
        route,
        "auth/register"
            | "auth/login"
            | "auth/telegram"
            | "auth/legacy/claim"
            | "auth/password/reset"
            | "auth/email/request"
            | "auth/email/verify"
            | "auth/telegram/web/start"
            | "auth/telegram/web/finish"
    );
    require(user > 0 || public, "authentication_required")?;
    if route == "auth/logout" {
        db::run(&app.db, move |c| {
            c.execute(
                "UPDATE account_sessions SET revoked_at=unixepoch() WHERE token_hash=?",
                [s(&u["token_hash"])],
            )?;
            Ok(())
        })
        .await?;
        return Ok(response(
            json!({"logged_out":true}),
            &[(COOKIE, "", 0), (CSRF, "", 0)],
        ));
    }
    let login = s(&b["login"]).to_ascii_lowercase();
    let phone = s(&b["phone"]).replace([' ', '(', ')', '-'], "");
    let identity = if user > 0 {
        user.to_string()
    } else if !login.is_empty() {
        login.clone()
    } else {
        phone.clone()
    };
    let ip = header(h, "x-real-ip").to_string();
    let kind = route.to_owned();
    let state = app.clone();
    let settings = db::run(&app.db, move |c| {
        limit(c, &kind, &ip, &identity)?;
        settings(c, &state.cfg)
    })
    .await?;
    if route.starts_with("auth/telegram") {
        let browser = digest(cookie(h, BROWSER));
        let web = route != "auth/telegram";
        let client = app
            .cfg
            .bot_token
            .split(':')
            .next()
            .unwrap_or("")
            .parse::<i64>()
            .unwrap_or(0);
        require(
            !web || (settings["telegram_login_available"] == true && client > 0),
            "telegram_login_unavailable",
        )?;
        if route == "auth/telegram/web/start" {
            return db::run(&app.db, move |c| {
                let (browser, nonce) = (token(32), token(32));
                c.execute(
                    "DELETE FROM telegram_login_challenges WHERE expires_at<=unixepoch()",
                    [],
                )?;
                c.execute(
                    "INSERT INTO telegram_login_challenges VALUES(?,?,unixepoch()+300)",
                    [digest(&browser), digest(&nonce)],
                )?;
                Ok(response(
                    json!({"client_id":client,"nonce":nonce,"expires_at":now()+300}),
                    &[(BROWSER, &browser, 300)],
                ))
            })
            .await;
        }
        let tg = if web {
            oidc(app, s(&b["id_token"]), client).await?
        } else {
            mini(s(&b["init_data"]), &app.cfg.bot_token)?
        };
        return db::run(&app.db,move|c|{
            let tx=c.transaction()?;
            if web{require(tx.execute("DELETE FROM telegram_login_challenges WHERE browser_hash=? AND nonce_hash=? AND expires_at>unixepoch()",[browser,digest(s(&tg["nonce"]))])?==1,TG)?;}
            let id=db::user(&tx,&tg,"")?;
            let version=n(&one(&tx,"SELECT version FROM account_credentials WHERE user_id=?",[id])?["version"]);
            let r=issue(&tx,id,version,if web{"site"}else{"mini_app"},"telegram",None)?;
            tx.commit()?;Ok(r)
        }).await;
    }
    let proof = digest(s(&b["code"]).trim());
    let email_id = s(if route == "auth/email/verify" {
        &b["id"]
    } else {
        &b["email_id"]
    })
    .to_string();
    let from_email =
        !email_id.is_empty() && matches!(route, "auth/email/verify" | "auth/password/reset");
    let legacy = route == "auth/legacy/claim";
    let register = route == "auth/register";
    let set_login = route == "account/credentials";
    let new_pw = s(&b["password"]);
    if register || legacy || set_login || route == "auth/login" {
        validate_login(&login)?;
    }
    if register {
        require(b["password"] == b["confirm_password"], "password_mismatch")?;
    }
    if legacy {
        require(
            phone.starts_with('+')
                && (8..=16).contains(&phone.len())
                && phone[1..].bytes().all(|b| b.is_ascii_digit()),
            "phone_invalid",
        )?;
    }
    let login_key = login.clone();
    let verify = route == "auth/email/verify";
    let (proof_key, proof_id) = (proof.clone(), email_id.clone());
    let cred = if register {
        Value::Null
    } else {
        db::run(&app.db,move|c|{
        let query="SELECT a.* FROM account_credentials a JOIN users u ON u.id=a.user_id WHERE u.is_banned=0 AND u.deletion_pending=0 AND u.merged_into_user_id IS NULL AND ";
        if from_email{
            return one(c,&format!("{query} EXISTS(SELECT 1 FROM account_email_tokens t WHERE t.user_id=a.user_id AND t.credential_version=a.version AND t.id=? AND t.token_hash=? AND t.purpose=? AND t.expires_at>unixepoch())"),params![proof_id,proof_key,if verify{"verify"}else{"reset"}])
        }
        if legacy{return one(c,&format!("{query} a.phone=? AND a.login IS NULL"),[phone])}
        if !public{return one(c,&format!("{query} a.user_id=?"),[user])}
        one(c,&format!("{query} a.login=?"),[login_key])
    }).await?
    };
    let uid = if !public { user } else { n(&cred["user_id"]) };
    let ver = n(&cred["version"]);
    let existing = || Some(s(&cred["password_hash"]).to_owned());
    if route == "auth/login" {
        password(new_pw, existing()).await?;
        return db::run(&app.db, move |c| {
            issue(c, uid, ver, "site", "password", None)
        })
        .await;
    }
    let code = token(24);
    let reset = matches!(route, "auth/password/reset" | "account/recovery/telegram");
    if register || legacy || set_login {
        if cred["login"].is_null() {
            require(b["accept_terms"] == true, "terms_required")?;
        }
        if set_login && (cred.is_null() || b["with_telegram"] == true) {
            require(cred["login"].is_null(), AUTH)?;
            fresh(&u)?;
        } else if !register {
            password(s(&b["current_password"]), existing()).await?;
        }
    } else if reset {
        require(!cred["login"].is_null(), AUTH)?;
        if !public {
            fresh(&u)?;
        } else if !from_email {
            require(
                bool::from(s(&cred["recovery_hash"]).as_bytes().ct_eq(proof.as_bytes())),
                AUTH,
            )?;
        }
    } else if !public {
        password(new_pw, existing()).await?;
        require(!cred["login"].is_null(), AUTH)?;
    }
    if route.contains("email") || from_email {
        require(
            settings["email_recovery_available"] == true,
            "email_recovery_unavailable",
        )?;
        if route == "auth/email/request" || route == "account/recovery/email" {
            let bind = !public;
            let address = if bind {
                s(&b["email"]).trim()
            } else {
                s(&cred["recovery_email"])
            }
            .to_string();
            if bind || !address.is_empty() {
                mail(app, uid, ver, address, bind, s(&u["token_hash"]).into()).await?;
            }
            return Ok(Json(json!({"accepted":true})).into_response());
        }
    }
    let encoded = if register || legacy || set_login || reset {
        password(new_pw, None).await?
    } else {
        String::new()
    };
    let route = route.to_string();
    db::run(&app.db,move|c|{
        let tx=c.transaction()?;
        if !public{require(!session(&tx,s(&u["token_hash"]))?.is_null(),AUTH)?;}
        let id=if register{db::user(&tx,&Value::Null,s(&b["referral_code"]))?}else{uid};
        let current=one(&tx,"SELECT version,recovery_hash FROM account_credentials WHERE user_id=?",[id])?;
        require(id>0&&n(&current["version"])==ver,AUTH)?;
        if from_email{
            let email=one(&tx,"DELETE FROM account_email_tokens WHERE user_id=? AND credential_version=? AND token_hash=? AND id=? AND expires_at>unixepoch() RETURNING email",params![id,ver,proof,email_id])?;
            require(!email.is_null(),AUTH)?;
            if verify{tx.execute("UPDATE account_credentials SET recovery_email=? WHERE user_id=?",params![s(&email["email"]),id])?;}
        }
        let result=if verify||route=="account/recovery/email/remove"{
            if !verify{
                tx.execute("DELETE FROM account_email_tokens WHERE user_id=?",[id])?;
                tx.execute("UPDATE account_credentials SET recovery_email=NULL WHERE user_id=?",[id])?;
            }
            Json(json!({"accepted":true})).into_response()
        }else if reset||route=="account/recovery/code"{
            if reset{
                if public&&!from_email{require(current["recovery_hash"]==proof,AUTH)?;}
                tx.execute("UPDATE account_credentials SET version=version+1,password_hash=?,updated_at=unixepoch() WHERE user_id=?",params![encoded,id])?;
                invalidate(&tx,id)?;
            }
            tx.execute("UPDATE account_credentials SET recovery_hash=?,updated_at=unixepoch() WHERE user_id=?",params![digest(&code),id])?;
            response(json!({"recovery_code":code}),if reset{&[(COOKIE,"",0),(CSRF,"",0)]}else{&[]})
        }else if register||set_login||legacy{
            require(one(&tx,"SELECT 1 FROM account_credentials WHERE login=? AND user_id<>?",params![login,id])?.is_null(),if register{"registration_failed"}else{"login_unavailable"})?;
            tx.execute("INSERT INTO account_credentials(user_id,login,password_hash,recovery_hash,terms_accepted_at,updated_at,version) VALUES(?,?,?,?,unixepoch(),unixepoch(),?) ON CONFLICT(user_id) DO UPDATE SET login=excluded.login,password_hash=excluded.password_hash,recovery_hash=excluded.recovery_hash,phone=NULL,phone_verified=0,version=excluded.version,updated_at=unixepoch(),terms_accepted_at=coalesce(terms_accepted_at,unixepoch())",params![id,login,encoded,digest(&code),ver+1])?;
            invalidate(&tx,id)?;
            issue(&tx,id,ver+1,if set_login{s(&u["source"])}else{"site"},"password",Some(code))?
        }else{bail!(Fault("route_not_found"))};
        tx.commit()?;Ok(result)
    }).await
}
async fn mail(
    app: &App,
    uid: i64,
    version: i64,
    address: String,
    bind: bool,
    session_id: String,
) -> Result<()> {
    use lettre::{
        AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
        transport::smtp::authentication::Credentials,
    };
    let cfg = app
        .cfg
        .smtp
        .as_ref()
        .ok_or(Fault("email_recovery_unavailable"))?;
    require(
        address.len() <= 254 && address.parse::<lettre::Address>().is_ok(),
        "email_invalid",
    )?;
    let (id, code) = (token(16), token(24));
    let link = format!(
        "{}/#{}/{}",
        app.origin,
        if bind { "verify-email" } else { "reset-email" },
        id
    );
    let seed = db::seed(&app.lang, false)?;
    let text = s(&seed["recovery_email.body"])
        .replace("{link}", &link)
        .replace("{code}", &code);
    let msg = Message::builder()
        .from(cfg.from.parse()?)
        .to(address.parse()?)
        .subject(s(&seed["recovery_email.subject"]))
        .body(text)?;
    let mut builder = if cfg.tls == "implicit" {
        AsyncSmtpTransport::<Tokio1Executor>::relay(&cfg.host)?
    } else {
        AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&cfg.host)?
    }
    .port(cfg.port);
    if !cfg.username.is_empty() {
        builder = builder.credentials(Credentials::new(cfg.username.clone(), cfg.password.clone()));
    }
    let mailer = builder.build();
    db::run(&app.db,move|c|{
        if bind{require(n(&session(c,&session_id)?["user_id"])==uid,AUTH)?;}
        c.execute("INSERT OR REPLACE INTO account_email_tokens(id,token_hash,user_id,credential_version,purpose,email,expires_at) VALUES(?,?,?,?,?,?,unixepoch()+1800)",params![id,digest(code),uid,version,if bind{"verify"}else{"reset"},address])?; Ok(())
    }).await?;
    tokio::spawn(async move {
        if mailer.send(msg).await.is_err() {
            tracing::warn!("recovery email delivery failed");
        }
    });
    Ok(())
}
