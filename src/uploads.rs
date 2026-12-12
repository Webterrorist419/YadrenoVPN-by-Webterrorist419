//! Module files are addressed only by opaque IDs and the owner/module tuple.
use crate::*;
use axum::extract::{Multipart, Path as Route};
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;
pub const MAX: usize = 20 * 1024 * 1024;
const BAD: &str = "invalid_request";
const MISSING: &str = "file_not_found";
fn dir() -> PathBuf {
    PathBuf::from("data/tmp/user_uploads")
}
fn valid(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}
pub async fn post(
    State(app): State<App>,
    Route(id): Route<String>,
    h: HeaderMap,
    form: Multipart,
) -> Response {
    match store(&app, id, &h, form).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => fault(e),
    }
}
async fn store(app: &App, id: String, h: &HeaderMap, mut form: Multipart) -> Result<Value> {
    require(header(h, "origin") == app.origin, "origin_invalid")?;
    let user = auth::current(app, h, true).await?;
    let uid = n(&user["user_id"]);
    require(uid > 0, "authentication_required")?;
    let m = modules::get(app, &id).await?;
    require(m.spec["uploads"] == true, "access_denied")?;
    let field = form
        .next_field()
        .await
        .map_err(|_| Fault(BAD))?
        .ok_or(Fault(BAD))?;
    let filename = field.file_name().unwrap_or_default().trim().to_string();
    require(
        field.name() == Some("file")
            && !field.headers().contains_key("content-transfer-encoding")
            && (1..=240).contains(&filename.len())
            && !filename.contains(['/', '\\'])
            && !filename.chars().any(char::is_control),
        BAD,
    )?;
    let mime = field
        .content_type()
        .unwrap_or("application/octet-stream")
        .to_string();
    let data = field.bytes().await.map_err(|_| Fault(BAD))?;
    require(
        !data.is_empty()
            && data.len() <= MAX
            && form.next_field().await.map_err(|_| Fault(BAD))?.is_none(),
        BAD,
    )?;
    let file = uuid::Uuid::new_v4().simple().to_string();
    let path = dir().join(&file);
    tokio::fs::create_dir_all(dir()).await?;
    let mut out = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .await?;
    let result=async{
        out.write_all(&data).await?;
        out.sync_all().await?;
        let size=data.len() as i64;
        let created=now();
        db::run(&app.db,move|c|{
            c.execute("INSERT INTO module_uploads(id,user_id,module_id,filename,content_type,size,relative_path,created_at) VALUES(?,?,?,?,?,?,?,?)",params![file,uid,id,filename,mime,size,format!("data/tmp/user_uploads/{file}"),created])?;
            Ok(json!({"file_id":file,"filename":filename,"content_type":mime,"size":size,"persistent":false,"expires_at":created+604800}))
        }).await
    }.await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(path).await;
    }
    result
}
pub async fn download(app: &App, uid: i64, m: &modules::Module, file: &str) -> Result<Response> {
    require(m.spec["uploads"] == true && valid(file), MISSING)?;
    let (id, mid) = (file.to_owned(), m.id.clone());
    let row=db::run(&app.db,move|c|one(c,"SELECT relative_path,size FROM module_uploads WHERE id=? AND user_id=? AND module_id=? AND (persistent=1 OR created_at>unixepoch()-604800)",params![id,uid,mid])).await?;
    require(!row.is_null(), MISSING)?;
    let path = Path::new(s(&row["relative_path"]));
    require(
        !path.is_absolute()
            && path
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_)))
            && [
                "data/tmp/user_uploads",
                "tmp/user_uploads",
                "data/user_uploads",
            ]
            .iter()
            .any(|root| path.starts_with(root)),
        MISSING,
    )?;
    let mut p = PathBuf::new();
    for segment in path.components() {
        p.push(segment);
        let meta = tokio::fs::symlink_metadata(&p)
            .await
            .map_err(|_| Fault(MISSING))?;
        require(
            !meta.is_symlink()
                && (p != path
                    || meta.is_file()
                        && meta.len() <= MAX as u64
                        && meta.len() as i64 == n(&row["size"])),
            MISSING,
        )?;
    }
    let bytes = tokio::fs::read(path).await?;
    Ok((
        [
            ("content-type", "application/octet-stream".to_owned()),
            ("x-content-type-options", "nosniff".to_owned()),
            ("cache-control", "no-store".to_owned()),
            (
                "content-disposition",
                format!("attachment; filename=\"{file}.bin\""),
            ),
        ],
        bytes,
    )
        .into_response())
}
pub fn clean(c: &Connection) -> Result<()> {
    let files = rows(
        c,
        "SELECT id FROM module_uploads WHERE persistent=0 AND created_at<unixepoch()-604800 AND relative_path='data/tmp/user_uploads/'||id LIMIT 500",
        [],
    )?;
    for item in files {
        let id = s(&item["id"]);
        if !valid(id) {
            continue;
        }
        match std::fs::remove_file(dir().join(id)) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            _ => continue,
        }
        c.execute(
            "DELETE FROM module_uploads WHERE id=? AND persistent=0",
            [id],
        )?;
    }
    Ok(())
}
