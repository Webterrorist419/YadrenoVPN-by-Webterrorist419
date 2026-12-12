use crate::*;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signer, SigningKey};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, Write},
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};
const BASE: &[u8] = include_bytes!("../web/prebuilt/base-ui.zip");
const WORKER: &str = include_str!("../web_tools/service_worker.js");
pub struct Ui {
    assets: BTreeMap<String, Bytes>,
    index: Bytes,
    frame: Bytes,
    frame_path: String,
    preview: Bytes,
    base: String,
    pub platform: String,
    pub etag: String,
    worker: Bytes,
    manifest: Value,
    package: Bytes,
}
fn identity(path: &Path) -> Result<(SigningKey, String)> {
    let key = path.join("secrets/ed25519.key");
    let id = path.join("identity.json");
    ensure!(
        key.exists() == id.exists(),
        "restore missing signing identity"
    );
    if !key.exists() {
        std::fs::create_dir_all(key.parent().unwrap())?;
        let seed = rand::random::<[u8; 32]>();
        let public = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
        let data = json!({"instance_id":uuid::Uuid::new_v4().to_string(),"key_id":digest(public),"public_key":STANDARD.encode(public)});
        config::private_write(&key, &seed)?;
        config::private_write(&id, &serde_json::to_vec(&data)?)?;
    }
    let private = SigningKey::from_bytes(
        &std::fs::read(&key)?
            .try_into()
            .map_err(|_| anyhow!("invalid signing key"))?,
    );
    let public = private.verifying_key().to_bytes();
    let data: Value = serde_json::from_slice(&std::fs::read(&id)?)?;
    ensure!(
        data["key_id"] == digest(public) && data["public_key"] == STANDARD.encode(public),
        "signing identity mismatch"
    );
    Ok((
        private,
        s(&data["instance_id"]).parse::<uuid::Uuid>()?.to_string(),
    ))
}
impl Ui {
    pub fn load(path: &Path, language: &str) -> Result<Self> {
        let (key, instance) = identity(path)?;
        let mut archive = ZipArchive::new(Cursor::new(BASE))?;
        let info: Value = serde_json::from_reader(archive.by_name("distribution.json")?)?;
        let platform = digest(BASE);
        let published = publication::read(path, &instance, &key.verifying_key())?;
        let default_build = digest(format!("{platform}{instance}"));
        let build = published
            .as_ref()
            .map(|v| v.build.as_str())
            .unwrap_or(&default_build[..32])
            .to_owned();
        let base = format!("/ui/versions/{build}/");
        let system = format!("/ui/platform/{platform}/");
        let mut files = json!({});
        let mut assets = BTreeMap::new();
        let mut pack = ZipWriter::new(Cursor::new(Vec::new()));
        let mut templates = BTreeMap::new();
        for (k, v) in info["files"].as_object().context("missing files")? {
            let mut data = Vec::new();
            archive.by_name(k)?.read_to_end(&mut data)?;
            ensure!(digest(&data) == v["sha256"], "invalid bundled asset");
            if let Ok(raw) = std::str::from_utf8(&data) {
                data = raw
                    .replace("__YADRENO_PLATFORM_V1__", &platform)
                    .replace("__YADRENO_BASE_BUILD_V1__", &build)
                    .replace("__YADRENO_BASE_INSTANCE_V1__", &instance)
                    .into_bytes();
            }
            if let Some(name) = k.strip_prefix("application/") {
                if published.is_some() {
                    continue;
                }
                files[name] = json!({"size":data.len(),"sha256":digest(&data)});
                pack.start_file(name, SimpleFileOptions::default())?;
                pack.write_all(&data)?;
                assets.insert(format!("{base}{name}"), Bytes::from(data));
            } else if let Some(name) = k.strip_prefix("platform/") {
                if name.ends_with(".html") {
                    templates.insert(name, String::from_utf8(data)?);
                } else {
                    assets.insert(format!("{system}{name}"), Bytes::from(data));
                }
            }
        }
        let (signed, package) = if let Some(v) = published {
            assets.extend(v.assets);
            (v.signed, v.package)
        } else {
            let manifest = json!({"format_version":3,"product":"yadreno-vpn","product_version":info["product_version"],
            "base_build_id":info["base_build_id"],"build_id":build,"instance_id":instance,"core_api":info["core_api"],
            "environment_contract":1,"customization_version":"base","key_id":digest(key.verifying_key().to_bytes()),
            "content_hash":digest(publication::canonical(&files)),"files":files,"requirements":info["requirements"]});
            let signature =
                STANDARD.encode(key.sign(&publication::canonical(&manifest)).to_bytes());
            let signed = json!({"manifest":manifest,"signature":signature});
            pack.start_file("manifest.json", SimpleFileOptions::default())?;
            pack.write_all(&serde_json::to_vec(&signed)?)?;
            let package = Bytes::from(pack.finish()?.into_inner());
            (signed, package)
        };
        let mut app: Value = serde_json::from_slice(
            assets
                .get(&format!("{base}application.json"))
                .context("missing application descriptor")?,
        )?;
        let titles: Value = assets
            .get(&format!("{base}page-titles.json"))
            .map(|data| serde_json::from_slice(data))
            .transpose()?
            .unwrap_or_default();
        for p in app["pages"].as_array_mut().context("invalid pages")? {
            if let Some(t) = titles["languages"][language][s(&p["id"])].as_str() {
                p["title"] = json!(t);
            }
        }
        let styles: Vec<_> = app["styles"]
            .as_array()
            .context("invalid styles")?
            .iter()
            .map(|x| format!("{base}{}", s(x)))
            .collect();
        let frame_path = format!("{base}frame.html");
        let frame_url = format!("{frame_path}?platform={platform}");
        let mut descriptor = json!({"entry":format!("{base}{}",s(&app["entry"])),"styles":styles,"pages":app["pages"],"language":language,"build_version":build,"version":signed["manifest"]["customization_version"],"instance_id":instance,"asset_base":base,"platform_version":platform,"frame_url":frame_url});
        let html = |name: &str, d: &Value| {
            Bytes::from(
                templates[name]
                    .replace(
                        "__APPLICATION_DESCRIPTOR__",
                        &d.to_string()
                            .replace('<', "\\u003c")
                            .replace('&', "\\u0026"),
                    )
                    .replace("__PAGE_TITLE__", "WTPN")
                    .replace(
                        "lang=\"ru\"",
                        &format!(
                            "lang=\"{language}\" dir=\"{}\"",
                            if matches!(language, "fa" | "ar") {
                                "rtl"
                            } else {
                                "ltr"
                            }
                        ),
                    ),
            )
        };
        let index = html("index.html", &descriptor);
        descriptor["mode"] = json!("live");
        let frame = html("frame.html", &descriptor);
        descriptor["mode"] = json!("preview");
        let preview = html("frame.html", &descriptor);
        let paths = |prefix: &str| {
            json!(
                assets
                    .keys()
                    .filter(|k| k.starts_with(prefix))
                    .collect::<Vec<_>>()
            )
            .to_string()
        };
        let worker = Bytes::from(
            WORKER
                .replace(
                    "__PLATFORM_CACHE__",
                    &json!(format!("yadreno.platform.{instance}.{platform}")).to_string(),
                )
                .replace(
                    "__APPLICATION_CACHE__",
                    &json!(format!("yadreno.application.{instance}.{build}")).to_string(),
                )
                .replace(
                    "__SHELL_CACHE__",
                    &json!(format!("yadreno.shell.{instance}.{platform}.{build}")).to_string(),
                )
                .replace("__FRAME_URL__", &json!(frame_url).to_string())
                .replace("__SYSTEM_ASSETS__", &paths(&system))
                .replace("__APPLICATION_ASSETS__", &paths(&base)),
        );
        Ok(Self {
            assets,
            index,
            frame,
            frame_path,
            base,
            preview,
            platform,
            etag: format!("\"{}\"", digest(publication::canonical(&signed))),
            worker,
            manifest: signed,
            package,
        })
    }
    pub fn serve(&self, path: &str) -> Option<Response> {
        let relative = path.strip_prefix(&self.base);
        let preview = relative == Some("preview.html");
        let order = path
            .strip_prefix("/orders/")
            .is_some_and(|v| !v.is_empty() && !v.contains('/'));
        let response = if path == "/"
            || order
            || relative == Some("index.html")
            || path == self.frame_path
            || preview
        {
            let (scripts, scope, content) = if path == self.frame_path || preview {
                (
                    "",
                    "'none'; frame-src 'none'; worker-src 'none'; sandbox allow-scripts allow-forms",
                    if preview {
                        self.preview.clone()
                    } else {
                        self.frame.clone()
                    },
                )
            } else {
                (
                    " https://telegram.org https://oauth.telegram.org",
                    "'self'; media-src blob:; frame-src 'self'; worker-src 'self'",
                    self.index.clone(),
                )
            };
            let csp = format!(
                "default-src 'none'; script-src 'self'{scripts}; style-src 'self' 'unsafe-inline'; font-src 'self'; img-src 'self' data:; connect-src {scope}; form-action 'none'; base-uri 'none'; frame-ancestors 'self' https://web.telegram.org"
            );
            (
                [
                    ("content-type", "text/html; charset=utf-8"),
                    ("content-security-policy", &csp),
                    ("cache-control", "no-store"),
                ],
                content,
            )
                .into_response()
        } else if path == "/sw.js" {
            (
                [
                    ("content-type", "application/javascript"),
                    ("cache-control", "no-cache"),
                    ("service-worker-allowed", "/"),
                ],
                self.worker.clone(),
            )
                .into_response()
        } else if path == "/api/v1/ui/manifest" {
            Json(&self.manifest).into_response()
        } else if path.strip_prefix("/api/v1/ui/packages/")
            == self.manifest["manifest"]["content_hash"].as_str()
        {
            ([("content-type", "application/zip")], self.package.clone()).into_response()
        } else {
            let data = if let Some(name) = path.strip_prefix("/ui/assets/") {
                self.assets.get(&format!("{}assets/{name}", self.base))?
            } else {
                self.assets.get(path)?
            };
            (
                [
                    (
                        "content-type",
                        mime_guess::from_path(path).first_or_octet_stream().as_ref(),
                    ),
                    ("access-control-allow-origin", "*"),
                    ("cache-control", "public,max-age=31536000,immutable"),
                ],
                data.clone(),
            )
                .into_response()
        };
        Some(response)
    }
}
#[test]
fn signed_pages() -> Result<()> {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let ui = Ui::load(&dir, "ar")?;
    let html = std::str::from_utf8(&ui.index)?;
    assert!(html.contains("dir=\"rtl\"") && !html.contains("__YADRENO"));
    assert_eq!(Ui::load(&dir, "ar")?.manifest, ui.manifest);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
