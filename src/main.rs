mod admin;
mod admin_keys;
mod api;
mod audience;
mod auth;
mod backup;
mod catalog_admin;
mod composition;
mod config;
mod controls;
mod coupons;
mod customize;
mod db;
mod editor;
mod finance;
mod gateway;
mod identity;
mod imports;
mod instance;
mod invoice;
mod jobs;
mod keys;
mod lifecycle;
mod links;
mod module_jobs;
mod modules;
mod pages;
mod panel;
mod payment;
mod policy;
mod profile;
mod publication;
mod removal;
mod rewards;
mod settlement;
mod subscriptions;
mod support;
mod telegram;
mod traffic;
mod ui;
mod uploads;
use anyhow::{Context, Result, anyhow, bail, ensure};
use axum::{
    Json,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use db::{one, rows, set, setting};
use rand::RngCore;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
fn n(v: &Value) -> i64 {
    v.as_i64().unwrap_or_default()
}
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}
fn digest(v: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(v))
}
fn token(size: usize) -> String {
    let mut buf = vec![0; size];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}
#[derive(Debug)]
struct Fault(&'static str);
impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Fault {}
fn require(ok: bool, code: &'static str) -> Result<()> {
    if !ok {
        bail!(Fault(code))
    }
    Ok(())
}
fn fault(e: anyhow::Error) -> Response {
    let code = e.downcast_ref::<Fault>().map(|e| e.0).unwrap_or_else(|| {
        tracing::error!("request failed, internal details suppressed");
        "internal_error"
    });
    let status = match code {
        "authentication_required"
        | "authentication_failed"
        | "telegram_authentication_failed"
        | "reauthentication_required" => 401,
        "invalid_request" | "login_invalid" | "email_invalid" | "password_invalid"
        | "password_mismatch" | "terms_required" | "promo_invalid" => 422,
        "credentials_changed"
        | "login_unavailable"
        | "registration_failed"
        | "action_unavailable"
        | "quote_expired"
        | "quote_changed"
        | "payment_method_unavailable" => 409,
        "access_denied" | "csrf_failed" | "origin_invalid" => 403,
        "file_not_found"
        | "operation_not_found"
        | "route_not_found"
        | "subscription_not_found"
        | "not_found" => 404,
        "method_not_allowed" => 405,
        "rate_limited" => 429,
        "authentication_busy"
        | "temporarily_unavailable"
        | "service_unavailable"
        | "module_unavailable"
        | "panel_unavailable" => 503,
        "internal_error" => 500,
        "subscription_owned"
        | "subscription_ambiguous"
        | "subscription_group_unavailable"
        | "login_taken"
        | "operation_pending"
        | "idempotency_conflict"
        | "order_unavailable" => 409,
        _ => 400,
    };
    (
        StatusCode::from_u16(status).unwrap(),
        Json(json!({"code":code,"details":{},"retryable":status>=500||status==429})),
    )
        .into_response()
}
pub struct Runtime {
    seed: Value,
    admin: Value,
    dialogs: telegram::Dialogs,
    modules: modules::Registry,
    cfg: config::Config,
    profile: profile::Cache,
    db: db::Pool,
    ui: Option<std::sync::RwLock<Arc<ui::Ui>>>,
    lang: String,
    origin: String,
    http: reqwest::Client,
}
pub type App = Arc<Runtime>;
fn header<'a>(h: &'a HeaderMap, name: &str) -> &'a str {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
}
fn html(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal");
        tokio::select! {_=term.recv()=>{},_=tokio::signal::ctrl_c()=>{}}
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
#[tokio::main(worker_threads = 4)]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(false)
        .init();
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [op, file, dest] = &args[..]
        && op == "import-config"
    {
        return config::convert(Path::new(file), Path::new(dest));
    }
    if let [op, file, dest, option] = &args[..] {
        match op.as_str() {
            "prepare-install" => {
                return instance::prepare(Path::new(file), Path::new(dest), Path::new(option));
            }
            "web-config" => return instance::with_web(Path::new(file), Path::new(dest), option),
            _ => {}
        }
    }
    if args == ["--version"] {
        println!("yadrenovpn {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let cfg = config::read(Path::new("rust-config.json"))?;
    if matches!(args.as_slice(),[op] if op=="--check-installed" || op=="--apply-web") {
        ensure!(
            cfg.database == Path::new("data/vpn_bot.db"),
            "unexpected installation database"
        );
    }
    let mut conn = db::open(&cfg.database, &cfg.language)?;
    let lang = setting(&conn, "installation_language")?;
    let origin = cfg
        .web_origin
        .clone()
        .unwrap_or(setting(&conn, "web_public_origin")?)
        .trim_end_matches('/')
        .to_string();
    let enabled = cfg.web_origin.is_some()
        || (args != ["--apply-web"] && setting(&conn, "web_enabled")? == "1");
    let port = cfg
        .web_port
        .unwrap_or(setting(&conn, "web_listen_port")?.parse().unwrap_or(18764));
    let offline = args == ["--offline"];
    ensure!(
        offline
            || args.is_empty()
            || matches!(args.as_slice(),[op] if matches!(op.as_str(),"--check"|"--check-installed"|"--apply-web"|"--publish-menu")),
        "usage: yadrenovpn [--check|--offline|--version|import-config config.py rust-config.json]"
    );
    ensure!(
        offline || cfg.bot_token.contains(':') && !cfg.admin_ids.is_empty(),
        "configure Telegram token and administrators"
    );
    if enabled {
        instance::origin(&origin)?;
    }
    let ui = if enabled {
        Some(std::sync::RwLock::new(Arc::new(ui::Ui::load(
            Path::new("web_runtime"),
            &lang,
        )?)))
    } else {
        None
    };
    if args == ["--apply-web"] {
        instance::apply(&mut conn, &cfg, port)?;
    }
    let modules = modules::load()?;
    if args == ["--check"] || args == ["--apply-web"] || args == ["--check-installed"] {
        db::check(&conn)?;
        println!("schema=141 language={lang} port={port}");
        return Ok(());
    }
    let app = Arc::new(Runtime {
        seed: db::seed(&lang, false)?,
        admin: db::seed("ru", true)?,
        dialogs: Default::default(),
        modules,
        profile: profile::Profile::load(&cfg),
        cfg,
        db: Arc::new(tokio::sync::Mutex::new(conn)),
        lang,
        origin,
        ui,
        http: reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(8))
            .timeout(std::time::Duration::from_secs(40))
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
    });
    if args == ["--publish-menu"] {
        return instance::menu(&app).await;
    }
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let router = axum::Router::new()
        .fallback(api::handle)
        .layer(axum::extract::DefaultBodyLimit::max(65536))
        .route(
            "/api/v1/modules/{id}/files",
            axum::routing::post(uploads::post)
                .layer(axum::extract::DefaultBodyLimit::max(uploads::MAX + 65536)),
        )
        .with_state(app.clone());
    if !offline {
        telegram::identify(&app)
            .await
            .map_err(|_| anyhow!("Telegram getMe failed"))?;
        tokio::spawn(telegram::listen(app.clone()));
        jobs::start(app.clone());
        if enabled {
            tokio::spawn(profile::poll(app.clone()));
        }
    }
    tracing::info!(port, enabled, "ready");
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}
