//! Read deployed format-3 publications without executing the original build tools.
use crate::*;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, VerifyingKey};
use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use zip::ZipArchive;
const MAX: u64 = 64 * 1024 * 1024;

pub struct Published {
    pub build: String,
    pub signed: Value,
    pub package: Bytes,
    pub assets: BTreeMap<String, Bytes>,
}
// Original signatures use sorted keys and ASCII JSON, including UTF-16 surrogate pairs.
pub fn canonical(value: &Value) -> Vec<u8> {
    use std::fmt::Write;
    let json = value.to_string();
    if json.bytes().all(|b| b < 127) {
        return json.into_bytes();
    }
    let mut out = String::with_capacity(json.len());
    for ch in json.encode_utf16() {
        if ch < 127 {
            out.push(ch as u8 as char)
        } else {
            write!(out, "\\u{ch:04x}").unwrap();
        }
    }
    out.into_bytes()
}
fn load(root: &Path, name: &str, limit: u64) -> Result<Vec<u8>> {
    let mut path = root.to_path_buf();
    for name in name.split('/') {
        ensure!(
            !name.is_empty() && name != "." && name != ".." && !name.contains(['\\', ':']),
            "invalid package path"
        );
        path.push(name);
        ensure!(
            !path.symlink_metadata()?.is_symlink(),
            "linked publication component"
        );
    }
    let meta = path.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= limit,
        "publication file exceeds limit"
    );
    Ok(std::fs::read(path)?)
}
pub fn read(root: &Path, instance: &str, key: &VerifyingKey) -> Result<Option<Published>> {
    if !root.join("active.json").try_exists()? {
        return Ok(None);
    }
    let pointer: Value = serde_json::from_slice(&load(root, "active.json", 4096)?)?;
    let build = s(&pointer["current"]);
    ensure!(
        build.len() == 32 && build.bytes().all(|b| b.is_ascii_hexdigit()),
        "bad active UI pointer"
    );
    let dir = format!("publications/{build}");
    let signed: Value =
        serde_json::from_slice(&load(root, &format!("{dir}/manifest.json"), 1024 * 1024)?)?;
    let manifest = &signed["manifest"];
    let signature = Signature::from_slice(&STANDARD.decode(s(&signed["signature"]))?)?;
    key.verify_strict(&canonical(manifest), &signature)?;
    ensure!(
        manifest["format_version"] == 3
            && manifest["product"] == "yadreno-vpn"
            && manifest["instance_id"] == instance
            && manifest["build_id"] == build
            && manifest["key_id"] == digest(key.to_bytes())
            && manifest["environment_contract"] == 1
            && manifest["core_api"]["min"].as_i64().is_some_and(|v| v <= 1)
            && n(&manifest["core_api"]["max"]) >= 1,
        "incompatible or untrusted UI"
    );
    let files = manifest["files"].as_object().context("missing UI files")?;
    ensure!(
        files.len() <= 4096 && digest(canonical(&manifest["files"])) == manifest["content_hash"],
        "bad UI inventory"
    );
    let data = load(root, &format!("{dir}/package.zip"), MAX)?;
    let mut archive = ZipArchive::new(Cursor::new(&data))?;
    ensure!(
        archive.len() == files.len() + 1 && archive.by_name("manifest.json")?.size() <= 1024 * 1024,
        "bad UI package"
    );
    let packaged: Value = serde_json::from_reader(archive.by_name("manifest.json")?)?;
    ensure!(packaged == signed, "mismatched UI archive");
    let mut remaining = MAX;
    let mut assets = BTreeMap::new();
    for (name, item) in files {
        ensure!(
            !name.contains(['\\', ':'])
                && name
                    .split('/')
                    .all(|p| !p.starts_with('.') && !p.is_empty()),
            "unsafe asset name"
        );
        let mut input = archive.by_name(name)?;
        let size = input.size();
        ensure!(
            size <= remaining && item["size"] == size,
            "asset size mismatch"
        );
        let mut content = Vec::new();
        std::io::Read::by_ref(&mut input)
            .take(size + 1)
            .read_to_end(&mut content)?;
        ensure!(
            content.len() as u64 == size && item["sha256"] == digest(&content),
            "asset hash mismatch"
        );
        assets.insert(format!("/ui/versions/{build}/{name}"), Bytes::from(content));
        remaining -= size;
    }
    ensure!(
        files.contains_key("application.json"),
        "missing UI descriptor"
    );
    drop(archive);
    Ok(Some(Published {
        build: build.to_owned(),
        package: data.into(),
        signed,
        assets,
    }))
}

#[test]
fn ascii_json() {
    assert_eq!(
        canonical(&json!({"z":"🔑","b":"я"})),
        br#"{"b":"\u044f","z":"\ud83d\udd11"}"#
    );
}
