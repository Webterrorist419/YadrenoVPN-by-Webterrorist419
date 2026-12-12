use crate::*;
use hmac::{Hmac, Mac};
use subtle::ConstantTimeEq;
fn sign(app: &App, payload: &str) -> Result<String> {
    require(!app.cfg.bot_token.is_empty(), "action_unavailable")?;
    let mut key = Hmac::<Sha256>::new_from_slice(app.cfg.bot_token.as_bytes())?;
    key.update(b"YadrenoClientImport/v1");
    let mut mac = Hmac::<Sha256>::new_from_slice(&key.finalize().into_bytes())?;
    mac.update(format!("{}\n{payload}", app.origin).as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}
pub fn validate(u: &str) -> Result<url::Url> {
    let parsed = url::Url::parse(u).map_err(|_| Fault("invalid_request"))?;
    require(
        matches!(parsed.scheme(), "http" | "https")
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && u.len() <= 8192
            && !u.contains(|x: char| x == '\\' || x.is_whitespace() || x.is_control()),
        "invalid_request",
    )?;
    Ok(parsed)
}
pub fn link(app: &App, u: &str) -> Result<String> {
    validate(u)?;
    let payload = format!("v1.{}", URL_SAFE_NO_PAD.encode(u));
    Ok(format!(
        "{}/open-client#token={payload}.{}",
        app.origin,
        sign(app, &payload)?
    ))
}
pub fn resolve(app: &App, b: &Value) -> Result<Value> {
    let (payload, sig) = s(&b["token"])
        .rsplit_once('.')
        .ok_or(Fault("invalid_request"))?;
    require(
        payload.len() < 11000 && bool::from(sign(app, payload)?.as_bytes().ct_eq(sig.as_bytes())),
        "invalid_request",
    )?;
    let data = URL_SAFE_NO_PAD
        .decode(
            payload
                .strip_prefix("v1.")
                .ok_or(Fault("invalid_request"))?,
        )
        .map_err(|_| Fault("invalid_request"))?;
    let raw = std::str::from_utf8(&data)?;
    let parsed = validate(raw)?;
    let (name, prefix, encoding) = match s(&b["client"]) {
        "happ" => ("Happ", "happ://add/", 0),
        "incy" => ("INCY", "incy://import/", 0),
        "v2raytun" => ("v2RayTun", "v2raytun://import/", 0),
        "hiddify" => ("Hiddify", "hiddify://import/", 0),
        "v2rayng" => ("v2rayNG", "v2rayng://install-config?url=", 1),
        "streisand" => ("Streisand", "streisand://import/", 0),
        "shadowrocket" => ("Shadowrocket", "sub://", 2),
        "exclave" => ("Exclave", "exclave://subscription?url=", 1),
        "v2box" => ("V2Box", "v2box://install-sub?url=", 1),
        _ => bail!(Fault("invalid_request")),
    };
    let encoded = match encoding {
        1 => raw
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"~()*!.'-_".contains(&b) {
                    char::from(b).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect::<String>(),
        2 => base64::engine::general_purpose::STANDARD.encode(parsed.as_str()),
        _ => raw.to_string(),
    };
    Ok(json!({"client_name":name,"uri":format!("{prefix}{encoded}"),"url":raw}))
}
pub fn page(lang: &str, path: &str) -> Result<Response> {
    let (mime, body) = match path {
        "/open-client" => {
            let mut messages = json!({});
            let mut text = include_str!("../web_api/client_import_assets/index.html").to_string();
            for (key, val) in db::seed(lang, false)?.as_object().unwrap() {
                if let Some(name) = key.strip_prefix("client_import.") {
                    messages[name] = val.clone();
                    text = text.replace(&format!("__TEXT_{name}__"), &html(s(val)));
                }
            }
            (
                "text/html; charset=utf-8",
                text.replace(
                    "__MESSAGES__",
                    &messages
                        .to_string()
                        .replace('<', "\\u003c")
                        .replace('&', "\\u0026"),
                )
                .replace(
                    "lang=\"ru\"",
                    &format!(
                        "lang=\"{lang}\" dir=\"{}\"",
                        if matches!(lang, "ar" | "fa") {
                            "rtl"
                        } else {
                            "ltr"
                        }
                    ),
                ),
            )
        }
        "/open-client/app.js" => (
            "text/javascript",
            include_str!("../web_api/client_import_assets/app.js").into(),
        ),
        "/open-client/style.css" => (
            "text/css",
            include_str!("../web_api/client_import_assets/style.css").into(),
        ),
        _ => bail!(Fault("route_not_found")),
    };
    Ok(([("content-type",mime),("x-robots-tag","noindex, nofollow"),("content-security-policy","default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'")],body).into_response())
}
