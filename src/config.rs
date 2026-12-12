use crate::*;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[derive(Serialize, Deserialize, Clone)]
pub struct Smtp {
    pub host: String,
    pub port: u16,
    pub tls: String,
    pub from: String,
    pub username: String,
    pub password: String,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub bot_token: String,
    pub admin_ids: Vec<i64>,
    pub language: String,
    pub database: PathBuf,
    pub telegram_api: Vec<String>,
    pub telegram_oauth: Vec<String>,
    pub smtp: Option<Smtp>,
    #[serde(default)]
    pub web_origin: Option<String>,
    #[serde(default)]
    pub web_port: Option<u16>,
}
pub fn read(file: &Path) -> Result<Config> {
    let cfg: Config = serde_json::from_slice(&std::fs::read(file)?)
        .map_err(|_| anyhow!("invalid configuration JSON"))?;
    db::seed(&cfg.language, false)?;
    for item in cfg.telegram_api.iter().chain(&cfg.telegram_oauth) {
        let url = url::Url::parse(item)?;
        ensure!(
            url.scheme() == "https"
                || url
                    .host_str()
                    .is_some_and(|h| h == "127.0.0.1" || h == "localhost"),
            "HTTPS required"
        );
    }
    ensure!(
        !cfg.telegram_api.is_empty() && !cfg.telegram_oauth.is_empty(),
        "missing Telegram endpoint"
    );
    Ok(cfg)
}
// Read manager-generated literals without evaluating user code, imports or expressions.
fn literal(src: &str, key: &str) -> Result<Option<Value>> {
    let re = regex::Regex::new(&format!(r"(?m)^\s*{key}\s*=\s*"))?;
    let Some(m) = re.find_iter(src).last() else {
        return Ok(None);
    };
    let data = &src[m.end()..];
    let mut raw = String::new();
    let mut quoted = None;
    let mut slash = false;
    let mut comment = false;
    let mut list = false;
    for ch in data.chars() {
        if ch == '\n' {
            if !list {
                break;
            }
            comment = false;
        }
        if comment {
            continue;
        }
        if slash {
            if ch != '\'' {
                raw.push('\\')
            }
            raw.push(ch);
            slash = false;
            continue;
        }
        if let Some(q) = quoted {
            if q == ch {
                raw.push('"');
                quoted = None;
            } else if ch == '\\' {
                slash = true
            } else {
                if ch == '"' {
                    raw.push('\\')
                }
                raw.push(ch);
            }
        } else {
            match ch {
                '\'' | '"' => {
                    quoted = Some(ch);
                    raw.push('"');
                }
                '#' => comment = true,
                '[' => {
                    raw.push(ch);
                    list = true
                }
                ']' => {
                    raw = raw.trim_end().trim_end_matches(',').to_string();
                    raw.push(ch);
                    list = false
                }
                _ => raw.push(ch),
            }
        }
    }
    let val = serde_json::from_str(&raw)
        .map_err(|_| anyhow!("expected literal configuration field {key}"))?;
    Ok(Some(val))
}
pub fn private_write(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.write(true).create_new(true).open(path)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(())
}
pub fn convert(file: &Path, dest: &Path) -> Result<()> {
    let src = std::fs::read_to_string(file)?;
    let get = |k: &str, default: &str| -> Result<String> {
        match literal(&src, k)? {
            None => Ok(default.to_string()),
            Some(Value::String(v)) => Ok(v),
            _ => bail!("invalid string field {k}"),
        }
    };
    let urls = |key: &str, default: &str| -> Result<Vec<String>> {
        match literal(&src, key)? {
            None => Ok(vec![default.to_string()]),
            Some(Value::String(v)) => Ok(vec![v]),
            Some(v) => Ok(serde_json::from_value(v)?),
        }
    };
    let host = get("RECOVERY_SMTP_HOST", "")?;
    let smtp = if host.is_empty() {
        None
    } else {
        Some(Smtp {
            host,
            port: serde_json::from_value(
                literal(&src, "RECOVERY_SMTP_PORT")?.unwrap_or(json!(587)),
            )?,
            tls: get("RECOVERY_SMTP_TLS", "starttls")?,
            from: get("RECOVERY_SMTP_FROM", "")?,
            username: get("RECOVERY_SMTP_USERNAME", "")?,
            password: get("RECOVERY_SMTP_PASSWORD", "")?,
        })
    };
    let metadata = file
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join("instance.json"));
    let web_port = if let Some(path) = metadata.filter(|p| p.is_file() && !p.is_symlink()) {
        let meta: Value = serde_json::from_slice(&std::fs::read(path)?)?;
        Some(
            meta["port"]
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .filter(|&v| v >= 1024)
                .context("invalid instance port")?,
        )
    } else {
        None
    };
    let cfg = Config {
        bot_token: get("BOT_TOKEN", "")?,
        admin_ids: serde_json::from_value(
            literal(&src, "ADMIN_IDS")?.context("missing ADMIN_IDS")?,
        )?,
        language: get("INSTALLATION_LANGUAGE", "en")?,
        database: "data/vpn_bot.db".into(),
        telegram_api: urls("TELEGRAM_API_URL", "https://api.telegram.org")?,
        telegram_oauth: urls("TELEGRAM_OAUTH_URL", "https://oauth.telegram.org")?,
        smtp,
        web_origin: None,
        web_port,
    };
    ensure!(
        !cfg.bot_token.is_empty() && !cfg.admin_ids.is_empty(),
        "missing bot or administrator"
    );
    private_write(dest, &serde_json::to_vec_pretty(&cfg)?)
}
#[test]
fn config_literals() {
    assert_eq!(
        literal("ADMIN_IDS = [\n1, # note\n2,\n]", "ADMIN_IDS").unwrap(),
        Some(json!([1, 2]))
    );
    assert_eq!(
        literal("BOT_TOKEN='abc#xyz' # hi", "BOT_TOKEN").unwrap(),
        Some(json!("abc#xyz"))
    );
    assert_eq!(
        literal("BOT_TOKEN='placeholder'\nBOT_TOKEN='real'", "BOT_TOKEN").unwrap(),
        Some(json!("real"))
    );
    assert!(literal("BOT_TOKEN=func()", "BOT_TOKEN").is_err());
}
