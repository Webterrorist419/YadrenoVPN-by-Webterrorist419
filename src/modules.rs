//! Optional, trusted native modules installed by the server owner. No interpreter,
//! command strings, inherited tokens or arbitrary paths from the HTTP request.
use crate::*;
use std::{collections::BTreeMap, fs, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Mutex,
};
const UNKNOWN: &str = "operation_not_found";
const FAILED: &str = "module_unavailable";
const INVALID: &str = "invalid_request";
pub type Registry = BTreeMap<String, Arc<Module>>;

pub struct Module {
    pub id: String,
    pub spec: Value,
    file: PathBuf,
    lock: Mutex<()>,
}
pub fn name(x: &str) -> bool {
    (1..=64).contains(&x.len())
        && x.as_bytes()[0].is_ascii_lowercase()
        && x.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
fn regular(p: &Path, max: u64) -> Result<()> {
    let meta = fs::symlink_metadata(p)?;
    require(meta.is_file() && meta.len() <= max, FAILED)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        require(meta.permissions().mode() & 0o022 == 0, FAILED)?;
    }
    Ok(())
}
pub fn load() -> Result<Registry> {
    let mut list = BTreeMap::new();
    let root = Path::new("custom_extensions");
    if !root.exists() {
        return Ok(list);
    }
    require(fs::symlink_metadata(root)?.is_dir(), FAILED)?;
    for item in fs::read_dir(root)? {
        let dir = item?;
        if !dir.file_type()?.is_dir() {
            continue;
        }
        let folder = dir.path();
        let data = folder.join("rust.json");
        if !data.is_file() {
            continue;
        }
        regular(&data, 65536)?;
        let spec: Value = serde_json::from_slice(&fs::read(data)?)?;
        let id = s(&spec["id"]).to_owned();
        require(
            name(&id)
                && dir.file_name() == id.as_str()
                && spec["protocol"] == 1
                && !s(&spec["version"]).is_empty(),
            FAILED,
        )?;
        let binary = folder.join("module");
        regular(&binary, 128 * 1024 * 1024)?;
        let buf = fs::read(&binary)?;
        require(
            buf.starts_with(b"\x7fELF") && spec["sha256"] == digest(&buf),
            FAILED,
        )?;
        for key in [
            "operations",
            "queries",
            "commands",
            "callbacks",
            "tasks",
            "webhooks",
        ] {
            if let Some(items) = spec.get(key) {
                require(
                    items
                        .as_array()
                        .is_some_and(|a| a.iter().all(|n| name(s(n)))),
                    FAILED,
                )?;
            }
        }
        let file = fs::canonicalize(binary)?;
        list.insert(
            id.clone(),
            Arc::new(Module {
                id,
                spec,
                file,
                lock: Mutex::new(()),
            }),
        );
    }
    Ok(list)
}

pub fn active(c: &Connection, id: &str) -> Result<bool> {
    Ok(setting(c, "custom_extensions_enabled")? == "1"
        && setting(c, &format!("rust_module_{id}"))? != "0")
}
pub fn available(c: &Connection, app: &App) -> Result<Vec<Value>> {
    let mut items = vec![];
    for (id, m) in &app.modules {
        if active(c, id)? {
            let mut item = json!({"id":id,"module_id":id,"version":m.spec["version"]});
            for key in [
                "title",
                "pages",
                "queries",
                "operations",
                "capabilities",
                "routes",
            ] {
                if let Some(val) = m.spec.get(key) {
                    item[key] = val.clone();
                }
            }
            items.push(item);
        }
    }
    Ok(items)
}
pub async fn get(app: &App, id: &str) -> Result<Arc<Module>> {
    let m = app.modules.get(id).ok_or(Fault(UNKNOWN))?.clone();
    let copy = id.to_owned();
    require(db::run(&app.db, move |c| active(c, &copy)).await?, UNKNOWN)?;
    Ok(m)
}

impl Module {
    pub fn allows(&self, kind: &str, key: &str) -> bool {
        self.spec[kind]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == key))
    }
    async fn execute(&self, request: Value) -> Result<Value> {
        let data = serde_json::to_vec(&request)?;
        require(data.len() <= 512 * 1024, INVALID)?;
        let mut child = tokio::process::Command::new(&self.file)
            .current_dir(self.file.parent().ok_or(Fault(FAILED))?)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let mut input = child.stdin.take().ok_or(Fault(FAILED))?;
        let mut output = child.stdout.take().ok_or(Fault(FAILED))?.take(65537);
        let mut bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(15), async {
            let feed = async move {
                input.write_all(&data).await?;
                input.shutdown().await
            };
            tokio::try_join!(feed, output.read_to_end(&mut bytes))?;
            require(
                bytes.len() <= 65536 && child.wait().await?.success(),
                FAILED,
            )
        })
        .await
        .map_err(|_| Fault(FAILED))??;
        let result: Value = serde_json::from_slice(&bytes).map_err(|_| Fault(FAILED))?;
        require(result.is_object() && result.get("result").is_some(), FAILED)?;
        Ok(result)
    }
    pub async fn invoke(
        &self,
        app: &App,
        uid: i64,
        phase: &str,
        key: &str,
        data: Value,
        receipt: &str,
    ) -> Result<Value> {
        let _guard = self.lock.lock().await;
        let id = self.id.clone();
        let (state,tg)=db::run(&app.db,move|c|{
            require(active(c,&id)?,UNKNOWN)?;
            let state=one(c,"SELECT value FROM extension_storage WHERE extension_id=? AND key=?",params![id,format!("rust.{uid}")])?;
            let tg=if uid>0{
                let u=one(c,"SELECT telegram_id FROM users WHERE id=? AND is_banned=0 AND deletion_pending=0 AND merged_into_user_id IS NULL",[uid])?;
                require(!u.is_null(),"access_denied")?;
                u["telegram_id"].clone()
            }else{Value::Null};
            Ok((serde_json::from_str::<Value>(s(&state["value"])).unwrap_or_default(),tg))
        }).await?;
        let response=self.execute(json!({"protocol":1,"module_id":self.id,"name":key,"phase":phase,"account_id":uid,"telegram_id":tg,"inputs":data,"state":state,"operation_id":receipt})).await?;
        let value = response["result"].clone();
        if phase != "query" {
            let module = self.id.clone();
            let operation = (phase == "operation").then(|| receipt.to_string());
            let task = self.spec["tasks"].clone();
            let webhooks = self.spec["webhooks"].clone();
            db::run(&app.db,move|c|{
                let tx=c.transaction()?;
                require(active(&tx,&module)?,UNKNOWN)?;
                if let Some(state)=response.get("state"){
                    tx.execute("INSERT INTO extension_storage(extension_id,key,value) VALUES(?,?,?) ON CONFLICT(extension_id,key) DO UPDATE SET value=excluded.value,updated_at=CURRENT_TIMESTAMP",params![module,format!("rust.{uid}"),state.to_string()])?;
                }
                if let Some(steps)=response["schedule"].as_array(){
                    require(steps.len()<=20,INVALID)?;
                    for step in steps{
                        let key=s(&step["name"]);
                        require(task.as_array().is_some_and(|a|a.iter().any(|v|v==key)),INVALID)?;
                        let time=n(&step["run_at"]);
                        require((now()-60..=now()+31536000).contains(&time),INVALID)?;
                        tx.execute("INSERT INTO extension_scheduled_tasks(task_id,extension_id,handler_name,user_id,payload,created_at,run_at,next_attempt_at)
                        VALUES(?,?,?,?,?,CURRENT_TIMESTAMP,datetime(?6,'unixepoch'),datetime(?6,'unixepoch'))",params![token(24),module,key,(uid>0).then_some(uid),step["payload"].to_string(),time])?;
                    }
                }
                if let Some(bind)=response.get("bind"){
                    let hook=s(&bind["name"]);
                    let reference=s(&bind["reference"]);
                    require(uid>0 && webhooks.as_array().is_some_and(|a|a.iter().any(|v|v==hook)) && (1..=200).contains(&reference.len()),INVALID)?;
                    require(tx.execute("INSERT INTO module_webhook_bindings(module_id,name,reference,user_id) VALUES(?,?,?,?) ON CONFLICT(module_id,name,reference) DO UPDATE SET user_id=excluded.user_id WHERE user_id=excluded.user_id",params![module,hook,reference,uid])?==1,"conflict")?;
                }
                if let Some(op)=operation{
                    require(tx.execute("UPDATE account_operations SET result_json=?,completed_at=unixepoch(),last_error_code=NULL WHERE id=? AND user_id=? AND completed_at IS NULL",params![response["result"].to_string(),op,uid])?==1,"conflict")?;
                }
                tx.commit()?;Ok(())
            }).await?;
        }
        Ok(value)
    }
}
pub async fn endpoint(
    app: &App,
    uid: i64,
    path: &[&str],
    post: bool,
    query: &str,
    body: Value,
    idem: String,
) -> Result<Response> {
    let [_, id, route, key] = path else {
        bail!(Fault(UNKNOWN))
    };
    let m = get(app, id).await?;
    let result = match (post, *route) {
        (false, "files") => return crate::uploads::download(app, uid, &m, key).await,
        (false, "queries") if m.allows("queries", key) => {
            let mut params = url::form_urlencoded::parse(query.as_bytes());
            let inputs = match params.next() {
                None => json!({}),
                Some((k, v)) if k == "inputs" => {
                    serde_json::from_str(&v).map_err(|_| Fault(INVALID))?
                }
                _ => bail!(Fault(INVALID)),
            };
            require(params.next().is_none() && inputs.is_object(), INVALID)?;
            json!({"result":m.invoke(app,uid,"query",key,inputs,"").await?})
        }
        (false, "operations") => {
            let prefix = format!("module.{id}.");
            let op = key.to_string();
            let v=db::run(&app.db,move|c|one(c,"SELECT * FROM account_operations WHERE user_id=? AND id=? AND substr(kind,1,length(?3))=?3",params![uid,op,prefix])).await?;
            require(!v.is_null(), UNKNOWN)?;
            let status = if !v["purged_at"].is_null() {
                "result_expired"
            } else if v["completed_at"].is_null() {
                "pending"
            } else {
                "completed"
            };
            json!({"operation_id":key,"state":status,"result":serde_json::from_str::<Value>(s(&v["result_json"])).unwrap_or_default()})
        }
        (true, "operations") if m.allows("operations", key) => {
            keys::validate_idem(&idem)?;
            let _guard = keys::lock(uid).lock().await;
            let kind = format!("module.{id}.{key}");
            let request = body.to_string();
            let hash = digest(&request);
            let row=db::run(&app.db,move|c|{
                let tx=c.transaction()?;
                tx.execute("INSERT OR IGNORE INTO account_operations(id,user_id,kind,idempotency_key,fingerprint,request_json,created_at) VALUES(?,?,?,?,?,?,unixepoch())",params![token(24),uid,kind,idem,hash,request])?;
                let row=one(&tx,"SELECT * FROM account_operations WHERE user_id=? AND kind=? AND idempotency_key=?",params![uid,kind,idem])?;
                require(row["fingerprint"]==hash || serde_json::from_str::<Value>(s(&row["request_json"])).ok()==serde_json::from_str::<Value>(&request).ok(),"idempotency_conflict")?;
                require(row["purged_at"].is_null(),"result_expired")?;
                tx.commit()?;Ok(row)
            }).await?;
            let op = s(&row["id"]);
            let result = if let Some(raw) = row["result_json"].as_str() {
                serde_json::from_str(raw)?
            } else {
                m.invoke(app, uid, "operation", key, body, op).await?
            };
            json!({"operation_id":op,"result":result})
        }
        _ => bail!(Fault(UNKNOWN)),
    };
    Ok(Json(result).into_response())
}
