//! Management commands are run before the Telegram listener is started.
use crate::*;
use config::Config;

fn validate(cfg: &Config) -> Result<()> {
    ensure!(
        cfg.database == Path::new("data/vpn_bot.db"),
        "service expects data/vpn_bot.db"
    );
    ensure!(
        cfg.admin_ids.iter().all(|v| *v > 0) && !cfg.admin_ids.is_empty(),
        "invalid administrator list"
    );
    ensure!(
        cfg.bot_token
            .split_once(':')
            .is_some_and(|(id, key)| id.parse::<u64>().is_ok()
                && !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))),
        "invalid token"
    );
    ensure!(
        cfg.web_port.is_none_or(|p| p >= 1024),
        "invalid service port"
    );
    if let Some(url) = &cfg.web_origin {
        origin(url)?;
    }
    Ok(())
}
pub fn origin(url: &str) -> Result<()> {
    let addr = url::Url::parse(url).map_err(|_| anyhow!("invalid origin"))?;
    ensure!(
        addr.scheme() == "https"
            && addr.origin().ascii_serialization() == url.trim_end_matches('/'),
        "invalid HTTPS origin"
    );
    Ok(())
}
pub fn prepare(file: &Path, dest: &Path, root: &Path) -> Result<()> {
    let mut cfg = config::read(file)?;
    validate(&cfg)?;
    let bot_id = cfg.bot_token.split_once(':').unwrap().0;
    let mut ports = std::collections::BTreeSet::<u16>::new();
    if root.is_dir() {
        for entry in std::fs::read_dir(root)? {
            let dir = entry?;
            if !dir.file_type()?.is_dir() {
                continue;
            }
            let config = dir.path().join("rust-config.json");
            let old = dir.path().join("instance.json");
            if config.is_file() && !config.is_symlink() {
                let item = config::read(&config)?;
                ensure!(
                    item.bot_token
                        .split_once(':')
                        .is_none_or(|(id, _)| id != bot_id),
                    "duplicate Telegram bot"
                );
                ports.insert(item.web_port.unwrap_or(18764));
            }
            if old.is_file() && !old.is_symlink() {
                let meta: Value = serde_json::from_slice(&std::fs::read(old)?)?;
                ensure!(meta["bot_id"] != bot_id, "duplicate Telegram bot");
                if let Some(p) = meta["port"].as_u64().and_then(|p| u16::try_from(p).ok()) {
                    ports.insert(p);
                }
            }
        }
    }
    let available =
        |p: &u16| !ports.contains(p) && std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok();
    if let Some(port) = cfg.web_port {
        ensure!(available(&port), "service port unavailable");
    } else {
        cfg.web_port = Some(
            (18764..29000)
                .find(available)
                .context("no free service port")?,
        );
    }
    config::private_write(dest, &serde_json::to_vec_pretty(&cfg)?)
}
pub fn with_web(file: &Path, dest: &Path, url: &str) -> Result<()> {
    let mut cfg = config::read(file)?;
    cfg.web_origin = if url == "off" {
        None
    } else {
        Some(url.to_string())
    };
    validate(&cfg)?;
    config::private_write(dest, &serde_json::to_vec_pretty(&cfg)?)
}

pub fn apply(c: &mut Connection, cfg: &Config, port: u16) -> Result<()> {
    validate(cfg)?;
    let tx = c.transaction()?;
    let enabled = cfg.web_origin.is_some();
    set(&tx, "web_enabled", if enabled { "1" } else { "0" })?;
    set(
        &tx,
        "web_public_origin",
        cfg.web_origin.as_deref().unwrap_or(""),
    )?;
    set(&tx, "web_listen_host", "127.0.0.1")?;
    set(&tx, "web_listen_port", &port.to_string())?;
    set(&tx, "web_trusted_proxies", "[\"127.0.0.1/32\"]")?;
    if enabled {
        let page = one(
            &tx,
            "SELECT coalesce(buttons_custom,buttons_default) AS layout FROM pages WHERE page_key='main'",
            [],
        )?;
        if let Ok(mut layout) = serde_json::from_str::<Vec<Value>>(s(&page["layout"]))
            && let Some(btn) = layout.iter_mut().find(|x| {
                x["id"] == "open_web_cabinet"
                    && x["action_type"] == "web_app"
                    && x["action_value"] == "%web_app_url%"
            })
            && btn["is_hidden"] == true
        {
            btn["is_hidden"] = json!(false);
            tx.execute("UPDATE pages SET buttons_custom=?,updated_at=CURRENT_TIMESTAMP WHERE page_key='main'",[serde_json::to_string(&layout)?])?;
        }
    }
    tx.commit()?;
    Ok(())
}
pub async fn menu(app: &App) -> Result<()> {
    let menu = if app.ui.is_some() {
        json!({"type":"web_app","text":"🌐","web_app":{"url":app.origin}})
    } else {
        json!({"type":"default"})
    };
    telegram::call(app, "setChatMenuButton", json!({"menu_button":menu})).await?;
    Ok(())
}

#[test]
fn explicit_web_setup_preserves_buttons() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let mut cfg: Config = serde_json::from_str(include_str!("../rust-config.example.json"))?;
    cfg.bot_token = "100000:local".into();
    cfg.admin_ids = vec![42];
    cfg.web_origin = Some("https://test.example".into());
    c.execute("UPDATE pages SET buttons_custom=json_insert(buttons_default,'$[#]',json_object('id','custom','label','value')) WHERE page_key='main'",[])?;
    apply(&mut c, &cfg, 19021)?;
    let buttons = rows(
        &c,
        "SELECT value FROM pages, json_each(buttons_custom) WHERE page_key='main'",
        [],
    )?;
    let layout = buttons
        .iter()
        .map(|b| serde_json::from_str::<Value>(s(&b["value"])).unwrap())
        .collect::<Vec<_>>();
    assert!(
        layout
            .iter()
            .any(|b| b["id"] == "open_web_cabinet" && b["is_hidden"] == false)
    );
    assert!(
        layout
            .iter()
            .any(|b| b["id"] == "custom" && b["label"] == "value")
    );
    cfg.web_origin = None;
    apply(&mut c, &cfg, 19021)?;
    assert_eq!(setting(&c, "web_enabled")?, "0");
    assert!(origin("http://test.example").is_err());
    assert!(origin("https://test.example/account").is_err());
    Ok(())
}
