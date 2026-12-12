//! Private runtime snapshots. Release packaging has an independent, fixed allowlist.
use crate::*;
use chrono::{Local, NaiveDate, NaiveTime};
use std::{fs, io, path::PathBuf};
use tokio::time::{Duration, sleep};
use zip::{ZipWriter, write::SimpleFileOptions};
type Archive = ZipWriter<fs::File>;
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        // Only the randomly named directory exclusively created by this invocation.
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub fn private_dir(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    Ok(())
}
fn append(zip: &mut Archive, path: &Path, name: &str) -> Result<()> {
    ensure!(path.symlink_metadata()?.is_file(), "expected regular file");
    let mut input = fs::File::open(path)?;
    zip.start_file(name, SimpleFileOptions::default().unix_permissions(0o600))?;
    io::copy(&mut input, zip)?;
    Ok(())
}
fn tree(zip: &mut Archive, path: &Path, relative: &str) -> Result<()> {
    if !path.try_exists()? || !path.symlink_metadata()?.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow!("invalid archive path"))?;
        if name.starts_with('.')
            || name.contains(['/', '\\', ':'])
            || name.ends_with(".pyc")
            || name.ends_with(".pyo")
            || matches!(name.as_str(), "node_modules" | "__pycache__")
            || (relative == "web_runtime"
                && matches!(
                    name.as_str(),
                    "cache" | "staging" | "preview" | "locks" | "source-lock"
                ))
            || (relative == "web_runtime/secrets" && name != "ed25519.key")
        {
            continue;
        }
        let arc = format!("{relative}/{name}");
        let ty = entry.file_type()?;
        if ty.is_dir() {
            tree(zip, &entry.path(), &arc)?
        } else if ty.is_file() {
            append(zip, &entry.path(), &arc)?
        }
    }
    Ok(())
}
fn package(
    stage: &Path,
    panels: &[(PathBuf, String)],
    data: &Path,
    day: NaiveDate,
) -> Result<PathBuf> {
    let file = stage.join("backup.zip");
    let mut zip = ZipWriter::new(fs::File::create_new(&file)?);
    append(&mut zip, &stage.join("vpn_bot.db"), "vpn_bot.db")?;
    for (path, name) in panels {
        append(&mut zip, path, name)?
    }
    for name in ["web_runtime", "custom_web", "custom_extensions"] {
        tree(&mut zip, Path::new(name), name)?;
    }
    zip.finish()?.sync_all()?;
    let target = data.join(format!("backup_{day}.zip"));
    fs::rename(file, &target)?;
    // Limit cleanup to dated archives produced by this runtime.
    for entry in fs::read_dir(data)? {
        let entry = entry?;
        let file = entry.file_name();
        let Some(date) = file
            .to_str()
            .and_then(|v| v.strip_prefix("backup_"))
            .and_then(|v| v.strip_suffix(".zip"))
            .and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok())
        else {
            continue;
        };
        if (day - date).num_days() >= 7 && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(target)
}
async fn collect(app: &App) -> Result<(PathBuf, usize)> {
    let root = Path::new("data/backups");
    fs::create_dir_all("data")?;
    if !root.try_exists()? {
        private_dir(root)?
    }
    ensure!(root.symlink_metadata()?.is_dir(), "bad backup root");
    let tmp = root.join(format!(".tmp-{}", token(16)));
    private_dir(&tmp)?;
    let stage = Staging(tmp);
    let file = stage.0.join("vpn_bot.db");
    let database = app.cfg.database.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let c = Connection::open_with_flags(&database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        c.backup("main", &file, None)?;
        let check = Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db::check(&check)
    })
    .await??;
    let servers = db::run(&app.db, |c| {
        rows(c, "SELECT * FROM servers WHERE is_active=1 ORDER BY id", [])
    })
    .await?;
    let mut panels = vec![];
    let mut seen = std::collections::BTreeSet::new();
    let mut failed = 0;
    for config in servers {
        if !seen.insert(panel::Panel::endpoint(&config)) {
            continue;
        }
        let id = n(&config["id"]);
        let name: String = s(&config["name"])
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '-')
            .take(48)
            .collect();
        let path = stage.0.join(format!("{id}.db"));
        let Ok(panel) = panel::Panel::connect(app, config).await else {
            failed += 1;
            continue;
        };
        match panel.backup(&path).await {
            Ok(ext) => panels.push((path, format!("server_{id}_{name}_x-ui.{ext}"))),
            Err(_) => failed += 1,
        }
    }
    let path = tokio::task::spawn_blocking(move || {
        package(&stage.0, &panels, root, Local::now().date_naive())
    })
    .await??;
    Ok((path, failed))
}
pub async fn send(app: &App, admin: Option<i64>) -> Result<usize> {
    if let Some(id) = admin {
        require(app.cfg.admin_ids.contains(&id), "access_denied")?;
    }
    let _lock = LOCK.try_lock().map_err(|_| Fault("operation_pending"))?;
    let (path, failed) = collect(app).await?;
    ensure!(
        path.metadata()?.len() <= 49_000_000,
        "backup exceeds Telegram limit"
    );
    let title = if admin.is_some() {
        "Ручная"
    } else {
        "Ежедневная"
    };
    let mut delivered = 0;
    for chat in &app.cfg.admin_ids {
        if admin.is_some_and(|uid| uid != *chat) {
            continue;
        }
        let data = tokio::fs::read(&path).await?;
        let file = reqwest::multipart::Part::bytes(data)
            .file_name(path.file_name().unwrap().to_string_lossy().into_owned())
            .mime_str("application/zip")?;
        let form=reqwest::multipart::Form::new().text("chat_id",chat.to_string())
            .text("caption",format!("📦 {title} резервная копия. Недоступных панелей — {failed}. Архив содержит конфиденциальные данные."))
            .text("protect_content","true").part("document",file);
        let result = app
            .http
            .post(format!(
                "{}/bot{}/sendDocument",
                app.cfg.telegram_api[0].trim_end_matches('/'),
                app.cfg.bot_token
            ))
            .multipart(form)
            .timeout(Duration::from_secs(120))
            .send()
            .await;
        if let Ok(res) = result
            && res.json::<Value>().await.is_ok_and(|v| v["ok"] == true)
        {
            delivered += 1;
        }
    }
    require(delivered > 0, "telegram_unavailable")?;
    Ok(failed)
}
async fn report(app: &App) -> Result<()> {
    let (stats,totals,servers)=db::run(&app.db,|c|{
        let stats=one(c,"SELECT (SELECT count(*) FROM users WHERE merged_into_user_id IS NULL) AS users,
            (SELECT count(DISTINCT user_id) FROM vpn_keys WHERE expires_at IS NULL OR datetime(expires_at)>CURRENT_TIMESTAMP) AS active,
            (SELECT count(*) FROM users WHERE created_at>=datetime('now','-1 day')) AS joined,
            (SELECT count(*) FROM vpn_keys) AS keys,
            (SELECT count(*) FROM vpn_keys WHERE expires_at IS NULL OR datetime(expires_at)>CURRENT_TIMESTAMP) AS live,
            (SELECT count(*) FROM vpn_keys WHERE datetime(expires_at)<=CURRENT_TIMESTAMP) AS expired,
            (SELECT count(*) FROM vpn_keys WHERE created_at>=datetime('now','-1 day')) AS issued,
            (SELECT count(*) FROM payments WHERE status='paid' AND paid_at>=datetime('now','-1 day')) AS paid,
            (SELECT count(*) FROM payments WHERE status='pending' AND created_at>=datetime('now','-1 day')) AS pending",[])?;
        let totals=rows(c,"SELECT base_currency,sum(payable_amount_minor) AS total FROM payments WHERE status='paid' AND paid_at>=datetime('now','-1 day') GROUP BY base_currency",[])?;
        Ok((stats,totals,rows(c,"SELECT name,is_active FROM servers",[])?))
    }).await?;
    let mut msg = telegram::translate(app, "scheduler.collect_daily_stats.6")
        .replace("{p0}", &Local::now().format("%Y-%m-%d").to_string());
    for (i, field) in [
        "users", "active", "joined", "keys", "live", "expired", "issued", "paid", "pending",
    ]
    .iter()
    .enumerate()
    {
        msg = msg.replace(&format!("{{p{}}}", i + 1), &stats[field].to_string());
    }
    let totals = totals
        .iter()
        .map(|row| {
            let cur = s(&row["base_currency"]);
            format!("{} {}", payment::amount(n(&row["total"]), cur), html(cur))
        })
        .collect::<Vec<_>>()
        .join(" + ");
    let list = servers
        .iter()
        .map(|row| {
            format!(
                "{} {}",
                if row["is_active"] == 1 { "🟢" } else { "⚪" },
                html(s(&row["name"]))
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    msg = msg
        .replace("{p10}", if totals.is_empty() { "0" } else { &totals })
        .replace("{p11}", &list);
    for id in &app.cfg.admin_ids {
        let _ = telegram::deliver(app, *id, 0, telegram::page(&msg, vec![])).await;
    }
    Ok(())
}
pub async fn daily(app: App) {
    loop {
        let tm = db::run(&app.db, |c| setting(c, "daily_tasks_time"))
            .await
            .unwrap_or_default();
        let target = NaiveTime::parse_from_str(&tm, "%H:%M")
            .unwrap_or_else(|_| NaiveTime::from_hms_opt(3, 0, 0).unwrap());
        let current = Local::now();
        let mut delay = (target - current.time()).num_seconds();
        if delay <= 0 {
            delay += 86400
        }
        sleep(Duration::from_secs(delay as u64)).await;
        if removal::scheduled(&app).await.is_err() {
            tracing::warn!("account cleanup deferred");
        }
        if report(&app).await.is_err() {
            tracing::warn!("daily report deferred");
        }
        sleep(Duration::from_secs(300)).await;
        if send(&app, None).await.is_err() {
            tracing::warn!("backup creation or delivery failed");
        }
    }
}
