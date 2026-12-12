//! The Telegram identity belongs to the configured bot, independently of an installed UI.
use crate::*;
use base64::engine::general_purpose::STANDARD;
use std::sync::RwLock;
#[derive(Clone)]
pub struct Profile {
    pub name: String,
    pub logo: Option<String>,
    photo: Bytes,
    unique: String,
}
pub type Cache = RwLock<Profile>;
const FILE: &str = "web_runtime/bot-profile.json";
fn id(cfg: &config::Config) -> i64 {
    cfg.bot_token
        .split_once(':')
        .and_then(|v| v.0.parse().ok())
        .unwrap_or_default()
}
impl Profile {
    fn parse(v: &Value, bot: i64) -> Result<Self> {
        let name = s(&v["name"]).trim();
        ensure!(
            bot > 0 && v["bot_id"] == bot && !name.is_empty() && name.len() < 512,
            "wrong bot profile"
        );
        let photo = STANDARD.decode(s(&v["photo"]))?;
        let logo = if photo.is_empty() {
            None
        } else {
            ensure!(
                photo.len() <= 4_194_304
                    && photo.starts_with(&[0xff, 0xd8, 0xff])
                    && digest(&photo) == v["photo_hash"],
                "invalid profile picture"
            );
            Some(format!("/ui/bot-avatar/{}.jpg", s(&v["photo_hash"])))
        };
        Ok(Self {
            name: name.to_owned(),
            logo,
            photo: photo.into(),
            unique: s(&v["unique_id"]).to_owned(),
        })
    }
    pub fn load(cfg: &config::Config) -> Cache {
        let path = Path::new(FILE);
        let value = path
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() < 6 * 1024 * 1024)
            .and_then(|_| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|v| Self::parse(&v, id(cfg)).ok());
        RwLock::new(value.unwrap_or_else(|| Self {
            name: "WTPN".to_owned(),
            photo: Bytes::new(),
            logo: None,
            unique: String::new(),
        }))
    }
}
pub fn serve(app: &App, path: &str, h: &HeaderMap) -> Result<Response> {
    let p = app.profile.read().map_err(|_| Fault("internal_error"))?;
    require(p.logo.as_deref() == Some(path), "not_found")?;
    let tag = format!("\"{}\"", digest(&p.photo));
    let mut response = if header(h, "if-none-match") == tag {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        p.photo.clone().into_response()
    };
    for (key, v) in [
        ("content-type", "image/jpeg"),
        ("etag", tag.as_str()),
        ("cache-control", "no-cache"),
        ("access-control-allow-origin", "*"),
    ] {
        response.headers_mut().insert(key, v.parse()?);
    }
    Ok(response)
}
async fn refresh(app: &App) -> Result<()> {
    let bot = id(&app.cfg);
    let me = telegram::call(app, "getMe", json!({})).await?;
    ensure!(
        me["id"] == bot && bot > 0 && !s(&me["first_name"]).is_empty(),
        "wrong bot"
    );
    let photos = telegram::call(
        app,
        "getUserProfilePhotos",
        json!({"user_id":bot,"limit":1}),
    )
    .await?;
    let mut value = json!({"bot_id":bot,"name":me["first_name"],"photo":null,"unique_id":null,"photo_hash":null});
    let current = app
        .profile
        .read()
        .map_err(|_| Fault("internal_error"))?
        .clone();
    if let Some(sizes) = photos["photos"][0].as_array() {
        let file = sizes
            .iter()
            .filter(|v| n(&v["width"]).min(n(&v["height"])) >= 84)
            .min_by_key(|v| n(&v["width"]) * n(&v["height"]))
            .or(sizes.last())
            .context("photo missing")?;
        let photo = if current.unique == s(&file["file_unique_id"]) && !current.photo.is_empty() {
            current.photo
        } else {
            let info = telegram::call(app, "getFile", json!({"file_id":file["file_id"]})).await?;
            let path = s(&info["file_path"]);
            ensure!(
                path.starts_with("photos/")
                    && !path.contains("..")
                    && n(&info["file_size"]) <= 4_194_304,
                "invalid photo"
            );
            let url = format!(
                "{}/file/bot{}/{path}",
                app.cfg.telegram_api[0].trim_end_matches('/'),
                app.cfg.bot_token
            );
            let mut r = app.http.get(url).send().await?.error_for_status()?;
            let mut bytes = vec![];
            while let Some(piece) = r.chunk().await? {
                ensure!(bytes.len() + piece.len() <= 4_194_304, "oversize photo");
                bytes.extend(piece);
            }
            bytes.into()
        };
        value["photo_hash"] = json!(digest(&photo));
        value["photo"] = json!(STANDARD.encode(photo));
        value["unique_id"] = file["file_unique_id"].clone();
    } else {
        ensure!(
            photos["photos"].as_array().is_some_and(Vec::is_empty),
            "missing Telegram profile"
        );
    }
    let next = Profile::parse(&value, bot)?;
    let tmp = format!("web_runtime/.profile-{}", token(12));
    config::private_write(Path::new(&tmp), &serde_json::to_vec(&value)?)?;
    std::fs::rename(&tmp, FILE)?;
    *app.profile.write().map_err(|_| Fault("internal_error"))? = next;
    Ok(())
}
pub async fn poll(app: App) {
    use tokio::time::{Duration, sleep, timeout};
    loop {
        let _ = timeout(Duration::from_secs(15), refresh(&app)).await;
        sleep(Duration::from_secs(300)).await;
    }
}
