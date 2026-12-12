use crate::*;
use rusqlite::{OptionalExtension, Params, TransactionBehavior, types::ValueRef};
use std::path::Path;
use tokio::sync::Mutex;

pub type Pool = Arc<Mutex<Connection>>;

pub async fn run<T: Send + 'static>(
    pool: &Pool,
    f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    let mut conn = pool.clone().lock_owned().await;
    tokio::task::spawn_blocking(move || f(&mut conn)).await?
}
pub fn rows(c: &Connection, sql: &str, p: impl Params) -> Result<Vec<Value>> {
    let mut stmt = c.prepare_cached(sql)?;
    let names: Vec<_> = stmt.column_names().into_iter().map(str::to_owned).collect();
    let mut cursor = stmt.query(p)?;
    let mut out = Vec::new();
    while let Some(row) = cursor.next()? {
        let mut obj = serde_json::Map::new();
        for (i, key) in names.iter().enumerate() {
            let val = match row.get_ref(i)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(i) => i.into(),
                ValueRef::Real(x) => x.into(),
                ValueRef::Text(s) => std::str::from_utf8(s)?.into(),
                ValueRef::Blob(_) => bail!("unexpected binary column"),
            };
            obj.insert(key.clone(), val);
        }
        out.push(Value::Object(obj));
    }
    Ok(out)
}
pub fn one(c: &Connection, sql: &str, p: impl Params) -> Result<Value> {
    Ok(rows(c, sql, p)?.into_iter().next().unwrap_or(Value::Null))
}
pub fn setting(c: &Connection, k: &str) -> Result<String> {
    Ok(
        c.query_row("SELECT value FROM settings WHERE key=?", [k], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten()
        .unwrap_or_default(),
    )
}
pub fn set(c: &Connection, k: &str, v: &str) -> Result<()> {
    c.execute("INSERT INTO settings(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[k,v])?;
    Ok(())
}
pub fn seed(lang: &str, admin: bool) -> Result<Value> {
    macro_rules! languages { ($($l:literal),*)=>{match lang { $($l=>if admin{include_str!(concat!("../locales/",$l,"/admin.json"))}else{include_str!(concat!("../locales/",$l,"/seed.json"))},)* _=>bail!("unsupported installation language")}}}
    let text = match (lang, admin) {
        ("de", false) => include_str!("../locales/de/seed.json"),
        ("fr", false) => include_str!("../locales/fr/seed.json"),
        ("de" | "fr", true) => include_str!("../locales/en/admin.json"),
        _ => languages!(
            "en", "ru", "ar", "es", "fa", "id", "ja", "pt", "sk", "tr", "vi", "zh-CN", "zh-TW"
        ),
    };
    Ok(serde_json::from_str(text)?)
}
fn buttons(v: &mut Value, lang: &str) {
    let role = match s(&v["id"]) {
        "btn_my_keys" | "btn_profile_my_keys" => "subscriptions",
        "btn_buy_key" | "btn_profile_buy" => "buy",
        "btn_trial" | "btn_key_show_subscription" => "green",
        "btn_key_devices" => "devices",
        _ if v["action_type"] == "internal" => match s(&v["action_value"]) {
            "cmd_my_keys" => "subscriptions",
            "cmd_buy" => "buy",
            "cmd_trial" => "green",
            _ => return,
        },
        _ => return,
    };
    v["color"] = json!(if role == "green" {
        "success"
    } else {
        "primary"
    });
    if lang == "ru" {
        if role == "subscriptions" {
            v["label"] = json!("🔑 Подписки")
        }
        if role == "buy" {
            v["label"] = json!(s(&v["label"]).replace("Купить ключ", "Купить подписку"))
        }
    }
}
fn localize(c: &Connection, new: bool) -> Result<()> {
    let lang = setting(c, "installation_language")?;
    let texts = seed(&lang, false)?;
    if new {
        set(
            c,
            "yadreno_admin_application_id",
            &uuid::Uuid::new_v4().to_string(),
        )?;
        let mut names = vec![];
        for (key, value) in texts.as_object().unwrap() {
            if let Some(k) = key.strip_prefix("setting.") {
                set(c, k, s(value))?;
            }
            if let Some(k) = key.strip_prefix("ui.") {
                c.execute(
                    "UPDATE user_ui_texts SET text_default=? WHERE text_key=?",
                    [s(value), k],
                )?;
            }
            if key.starts_with("account_name.") {
                names.push(value);
            }
            for table in ["tariffs", "tariff_groups"] {
                if let Some(id) = key
                    .strip_prefix(&format!("{table}."))
                    .and_then(|k| k.strip_suffix(".name"))
                {
                    c.execute(
                        &format!("UPDATE {table} SET name=? WHERE id=?"),
                        [s(value), id],
                    )?;
                }
            }
        }
        if !names.is_empty() {
            set(c, "account_name_pool", &json!(names).to_string())?;
        }
    }
    for page in rows(
        c,
        "SELECT page_key,buttons_default,buttons_custom FROM pages",
        [],
    )? {
        let key = s(&page["page_key"]);
        if new && let Some(text) = texts[format!("page.{key}.text")].as_str() {
            c.execute(
                "UPDATE pages SET text_default=? WHERE page_key=?",
                [text, key],
            )?;
        }
        for field in ["buttons_default", "buttons_custom"] {
            let Ok(mut list) = serde_json::from_str::<Vec<Value>>(s(&page[field])) else {
                continue;
            };
            let before = list.clone();
            for btn in &mut list {
                if new
                    && let Some(label) =
                        texts[format!("page.{key}.button.{}", s(&btn["id"]))].as_str()
                {
                    btn["label"] = json!(label);
                }
                buttons(btn, &lang);
            }
            if list != before {
                c.execute(
                    &format!(
                        "UPDATE pages SET {field}=?,updated_at=CURRENT_TIMESTAMP WHERE page_key=?"
                    ),
                    [&json!(list).to_string(), key],
                )?;
            }
        }
    }
    Ok(())
}
pub fn check(c: &Connection) -> Result<()> {
    ensure!(
        c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
        "database integrity check failed"
    );
    ensure!(
        c.prepare("PRAGMA foreign_key_check")?
            .query([])?
            .next()?
            .is_none(),
        "orphaned records"
    );
    Ok(())
}
pub fn open(path: &Path, lang: &str) -> Result<Connection> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut c = Connection::open(path)?;
    c.busy_timeout(std::time::Duration::from_secs(10))?;
    let new = !c.table_exists(None, "schema_version")?;
    let version = if new {
        ensure!(
            c.query_row(
                "SELECT count(*) FROM sqlite_master WHERE type='table'",
                [],
                |r| r.get::<_, i64>(0)
            )? == 0,
            "unrecognized database"
        );
        134
    } else {
        check(&c)?;
        let ver = c.query_row("SELECT version FROM schema_version", [], |r| {
            r.get::<_, i64>(0)
        })?;
        ensure!((134..=141).contains(&ver), "unsupported schema {ver}");
        if ver < 141 && path != Path::new(":memory:") {
            let dst = path.with_extension(format!("v{ver}.{}.bak", uuid::Uuid::new_v4()));
            c.backup("main", dst, None)?;
        }
        ver
    };
    if version < 141 {
        c.execute_batch("PRAGMA foreign_keys=OFF")?;
        let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if new {
            tx.execute_batch(include_str!("sql/134.sql"))?;
            set(&tx, "installation_language", lang)?;
        }
        for v in version + 1..=141 {
            if v == 138 {
                localize(&tx, new)?;
            } else {
                tx.execute_batch(match v {
                    135 => include_str!("sql/135.sql"),
                    136 => include_str!("sql/136.sql"),
                    137 => include_str!("sql/137.sql"),
                    139 => include_str!("sql/139.sql"),
                    140 => include_str!("sql/140.sql"),
                    141 => include_str!("sql/141.sql"),
                    _ => unreachable!(),
                })?;
            }
            tx.execute("UPDATE schema_version SET version=?", [v])?;
        }
        check(&tx)?;
        tx.commit()?;
    }
    c.execute_batch("PRAGMA foreign_keys=ON;PRAGMA journal_mode=WAL;PRAGMA synchronous=NORMAL;PRAGMA cache_size=-8192;PRAGMA temp_store=MEMORY")?;
    c.execute_batch(
        "CREATE TABLE IF NOT EXISTS rust_traffic_offsets (
        key_id INTEGER PRIMARY KEY REFERENCES vpn_keys(id) ON DELETE CASCADE,
        sub_id TEXT NOT NULL, carried INTEGER NOT NULL CHECK(carried>=0));
        CREATE TABLE IF NOT EXISTS rust_key_sync(
            key_id INTEGER PRIMARY KEY REFERENCES vpn_keys(id) ON DELETE CASCADE,
            access_dirty INTEGER NOT NULL DEFAULT 0, month TEXT DEFAULT '', reset_stage TEXT DEFAULT '',
            next_try INTEGER NOT NULL DEFAULT 0);",
    )?;
    c.set_prepared_statement_cache_capacity(96);
    Ok(c)
}
pub fn user(c: &Connection, tg: &Value, referrer: &str) -> Result<i64> {
    let id = n(&tg["id"]);
    let mut uid = if id > 0 {
        n(&one(c, "SELECT id FROM users WHERE telegram_id=?", [id])?["id"])
    } else {
        0
    };
    if uid == 0 {
        use rand::distributions::{Alphanumeric, DistString};
        let code = loop {
            let value = Alphanumeric.sample_string(&mut rand::rngs::OsRng, 8);
            if one(c, "SELECT 1 FROM users WHERE referral_code=?", [&value])?.is_null() {
                break value;
            }
        };
        // Only legacy phone accounts use the name pool. Current logins and Telegram IDs
        // use their native display names and leave the optional, unique alias empty.
        c.execute("INSERT INTO users(telegram_id,referral_code,last_activity_at,referred_by) VALUES(?,?,unixepoch(),(SELECT id FROM users WHERE referral_code=? AND deletion_pending=0 AND merged_into_user_id IS NULL))",params![tg["id"].as_i64(),code,(!referrer.is_empty()).then_some(referrer)])?;
        uid = c.last_insert_rowid();
        let r = one(
            c,
            "SELECT created_at, strftime('%Y-%m-%dT%H:%M:%SZ',created_at) AS stamp,referred_by FROM users WHERE id=?",
            [uid],
        )?;
        let event = format!("evt_{}", uuid::Uuid::new_v4().simple());
        let payments = json!({"contract_version":1,"total_count":0,"successful_count":0,"paid_key_count":0,"last_payment_at":null,"has_ever_paid_key":false,"amounts_by_currency":{}});
        let payload = json!({"contract_version":if id>0{1}else{2},"event_id":event,"event":"user.registered","occurred_at":r["stamp"],"user_id":uid,"telegram_id":tg["id"],"user":{"user_id":uid,"telegram_id":tg["id"],"referrer_user_id":r["referred_by"],"payments":payments},"payment":null});
        c.execute("INSERT INTO core_events(event_id,event_name,source_id,occurred_at,payload) VALUES(?,'user.registered',?,?,?)",params![event,uid.to_string(),s(&r["created_at"]),payload.to_string()])?;
    }
    if id > 0 {
        c.execute("UPDATE users SET username=?,first_name=?,last_name=?,last_activity_at=unixepoch(),is_bot_blocked=0 WHERE id=?",params![tg["username"].as_str(),tg["first_name"].as_str(),tg["last_name"].as_str(),uid])?;
    }
    Ok(uid)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registrations_outgrow_aliases() -> Result<()> {
        let c = open(Path::new(":memory:"), "ru")?;
        for id in 1..=128 {
            user(&c, &json!({"id":id}), "")?;
            user(&c, &Value::Null, "")?;
        }
        let counts = one(
            &c,
            "SELECT count(*) AS total,count(distinct referral_code) AS codes,count(account_name) AS aliases FROM users",
            [],
        )?;
        assert_eq!(counts, json!({"total":256,"codes":256,"aliases":0}));
        assert_eq!(
            one(
                &c,
                "SELECT count(*) AS total FROM core_events WHERE event_name='user.registered'",
                []
            )?["total"],
            256
        );
        Ok(())
    }
    #[test]
    fn locales() -> Result<()> {
        for l in [
            "en", "ru", "fr", "ar", "de", "es", "fa", "id", "ja", "pt", "sk", "tr", "vi", "zh-CN",
            "zh-TW",
        ] {
            let c = open(Path::new(":memory:"), l)?;
            assert_eq!(setting(&c, "installation_language")?, l);
            assert_eq!(
                n(&one(&c, "SELECT version FROM schema_version", [])?["version"]),
                141
            );
            assert_eq!(
                n(&one(&c, "SELECT count(*) AS total FROM pages", [])?["total"]),
                83
            );
            assert!(seed(l, true)?.is_object());
            let uid = user(&c, &json!({"id":100,"first_name":"test"}), "")?;
            assert_eq!(uid, user(&c, &json!({"id":100}), "")?);
            check(&c)?;
        }
        Ok(())
    }
}
