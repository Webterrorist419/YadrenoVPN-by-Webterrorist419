use crate::*;
use hmac::{Hmac, Mac};
use telegram::{btn, page};
const INVALID: &str = "invalid_request";
const DENIED: &str = "access_denied";
const MISSING: &str = "operation_not_found";
pub async fn dashboard(app: &App, args: &[&str]) -> Result<Value> {
    let id = args.get(1).copied().unwrap_or_default();
    let op = if id == "all" {
        Some("custom_extensions_enabled".into())
    } else if app.modules.contains_key(id) {
        Some(format!("rust_module_{id}"))
    } else {
        None
    };
    let value = args.get(2).copied().unwrap_or_default().to_owned();
    let state = app.clone();
    db::run(&app.db,move|c|{
        if let Some(key)=op{
            require(value=="0"||value=="1",INVALID)?;
            set(c,&key,&value)?;
        }
        let enabled=setting(c,"custom_extensions_enabled")?=="1";
        let mut keys=vec![vec![btn(if enabled{"✅ Выключить"}else{"Включить"},if enabled{"admin_modules:all:0"}else{"admin_modules:all:1"})]];
        let mut title=format!("🧩 Расширения · {}",state.modules.len());
        for (id,m) in &state.modules{
            let active=setting(c,&format!("rust_module_{id}"))?!="0";
            let stats=one(c,"SELECT count(*) AS waiting,SUM(state='degraded') AS failed FROM (SELECT state FROM extension_event_deliveries WHERE extension_id=?1 UNION ALL SELECT state FROM extension_scheduled_tasks WHERE extension_id=?1) WHERE state<>'completed'",[id])?;
            title.push_str(&format!("\n<b>{id}</b> · {} · задач {} · ошибок {}",html(s(&m.spec["version"])),stats["waiting"],n(&stats["failed"])));
            if id.len()<=46{keys.push(vec![btn(&format!("{} {id}",if active{"☑"}else{"☐"}),&format!("admin_modules:{id}:{}",if active{0}else{1}))]);}
        }
        keys.push(vec![btn("⬅️","admin_bot_settings")]);
        Ok(page(&title,keys))
    }).await
}

pub async fn chat(app: &App, uid: i64, cmd: &str, text: &str, idem: &str) -> Result<Option<Value>> {
    let (id, phase, key, input) = if let Some(action) = cmd.strip_prefix("module:") {
        let mut parts = action.splitn(3, ':');
        (
            parts.next().unwrap_or_default(),
            "callback",
            parts.next().unwrap_or_default(),
            parts.next().unwrap_or_default(),
        )
    } else {
        let first = text.split_whitespace().next().unwrap_or_default();
        let key = first
            .trim_start_matches('/')
            .split('@')
            .next()
            .unwrap_or_default();
        let Some(m) = app.modules.values().find(|m| m.allows("commands", key)) else {
            return Ok(None);
        };
        (&*m.id, "command", key, text[first.len()..].trim())
    };
    let m = modules::get(app, id).await?;
    require(
        m.allows(
            if phase == "command" {
                "commands"
            } else {
                "callbacks"
            },
            key,
        ),
        MISSING,
    )?;
    let v = m
        .invoke(app, uid, phase, key, json!({"text":input}), idem)
        .await?;
    let text = s(&v["text"]);
    require(!text.is_empty() && text.chars().count() <= 4096, INVALID)?;
    let mut kb = vec![];
    if let Some(buttons) = v["buttons"].as_array() {
        for b in buttons.iter().take(30) {
            let method = s(&b["callback"]);
            let payload = format!("module:{id}:{method}:{}", s(&b["data"]));
            require(
                m.allows("callbacks", method) && payload.len() <= 64,
                INVALID,
            )?;
            kb.push(vec![btn(s(&b["label"]), &payload)]);
        }
    }
    kb.push(vec![telegram::home(app)]);
    Ok(Some(page(&html(text), kb)))
}

pub async fn accept(app: &App, path: &str, h: &HeaderMap, data: Bytes) -> Result<Response> {
    let (id, key) = path
        .trim_start_matches("/webhooks/modules/")
        .split_once('/')
        .ok_or(Fault(MISSING))?;
    let m = modules::get(app, id).await?;
    require(m.allows("webhooks", key), MISSING)?;
    let secret = tokio::fs::read(Path::new("custom_extensions").join(id).join("webhook.key"))
        .await
        .map_err(|_| Fault(DENIED))?;
    let stamp = header(h, "x-webhook-timestamp");
    require(
        (32..=1024).contains(&secret.len())
            && stamp.parse::<i64>().is_ok_and(|t| t.abs_diff(now()) <= 300),
        DENIED,
    )?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&secret)?;
    mac.update(format!("{stamp}.{id}.{key}.").as_bytes());
    mac.update(&data);
    mac.verify_slice(&hex::decode(header(h, "x-webhook-signature")).map_err(|_| Fault(DENIED))?)
        .map_err(|_| Fault(DENIED))?;
    let body: Value = serde_json::from_slice(&data).map_err(|_| Fault(INVALID))?;
    let (id, key, ver) = (id.to_owned(), key.to_owned(), m.spec["version"].clone());
    let receipt=db::run(&app.db,move|c|{
        let tx=c.transaction()?;
        let event=s(&body["event_id"]);
        require((1..=200).contains(&event.len()),INVALID)?;
        let hash=digest(body.to_string());
        let old=one(&tx,"SELECT id,fingerprint FROM module_webhooks WHERE module_id=? AND name=? AND event_id=?",params![id,key,event])?;
        if !old.is_null(){
            require(old["fingerprint"]==hash,"conflict")?;
            return Ok(json!({"accepted":true,"event_id":old["id"],"duplicate":true}))
        }
        let uid=if let Some(reference)=body["reference"].as_str(){
            let binding=one(&tx,"SELECT user_id FROM module_webhook_bindings WHERE module_id=? AND name=? AND reference=?",params![id,key,reference])?;
            Some(binding["user_id"].as_i64().ok_or(Fault(DENIED))?)
        }else{None};
        let task=token(24);
        let receipt=uuid::Uuid::new_v4().simple().to_string();
        tx.execute("INSERT INTO module_webhooks(id,module_id,name,version,event_id,fingerprint,payload_json,task_id,created_at) VALUES(?,?,?,?,?,?,?,?,unixepoch())",
              params![receipt,id,key,s(&ver),event,hash,body.to_string(),task])?;
        tx.execute("INSERT INTO extension_scheduled_tasks(task_id,extension_id,handler_name,user_id,payload,created_at,run_at,next_attempt_at)
            VALUES(?,?,?,?,?,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)",params![task,id,format!("webhook_{}",&digest(&key)[..24]),uid,json!({"webhook_id":receipt}).to_string()])?;
        tx.commit()?;Ok(json!({"accepted":true,"event_id":receipt,"duplicate":false}))
    }).await?;
    Ok(Json(receipt).into_response())
}

fn claim(c: &mut Connection, m: &modules::Module) -> Result<Vec<Value>> {
    if !modules::active(c, &m.id)? {
        return Ok(vec![]);
    }
    let tx = c.transaction()?;
    if let Some(events) = m.spec["events"].as_object() {
        for (event, handler) in events {
            require(modules::name(s(handler)), INVALID)?;
            tx.execute("INSERT OR IGNORE INTO extension_event_deliveries(event_id,extension_id,handler_name)
                SELECT event_id,?,? FROM core_events WHERE event_name=? AND NOT EXISTS(SELECT 1 FROM extension_event_deliveries d WHERE d.event_id=core_events.event_id AND d.extension_id=? AND d.handler_name=?) ORDER BY occurred_at LIMIT 50",
                params![m.id,s(handler),event,m.id,s(handler)])?;
        }
    }
    let mut batch = vec![];
    for (table, query) in [
        (
            "extension_scheduled_tasks",
            "SELECT id,task_id AS receipt,handler_name,user_id,payload FROM extension_scheduled_tasks WHERE run_at<=CURRENT_TIMESTAMP",
        ),
        (
            "extension_event_deliveries",
            "SELECT d.id,d.event_id AS receipt,d.handler_name,json_extract(e.payload,'$.user_id') AS user_id,e.payload,e.event_name FROM extension_event_deliveries d JOIN core_events e ON d.event_id=e.event_id WHERE 1",
        ),
    ] {
        let sql = format!(
            "{query} AND extension_id=? AND ((state='pending' AND next_attempt_at<=CURRENT_TIMESTAMP) OR (state='processing' AND lease_until<CURRENT_TIMESTAMP)) ORDER BY id LIMIT 8"
        );
        for mut job in rows(&tx, &sql, [&m.id])? {
            let lease = token(24);
            let id = n(&job["id"]);
            let mut payload: Value = serde_json::from_str(s(&job["payload"]))?;
            let mut phase = "task";
            if let Some(event) = job["event_name"].as_str() {
                if m.spec["events"][event] != job["handler_name"] {
                    continue;
                }
                phase = "event";
            } else if let Some(webhook) = payload["webhook_id"].as_str() {
                let hook = one(
                    &tx,
                    "SELECT name,payload_json FROM module_webhooks WHERE module_id=? AND id=? AND task_id=?",
                    params![m.id, webhook, s(&job["receipt"])],
                )?;
                if !m.allows("webhooks", s(&hook["name"])) {
                    continue;
                }
                phase = "webhook";
                job["handler_name"] = hook["name"].clone();
                payload = serde_json::from_str(s(&hook["payload_json"]))?;
            } else if !m.allows("tasks", s(&job["handler_name"])) {
                continue;
            }
            tx.execute(&format!("UPDATE {table} SET state='processing',attempts=attempts+1,claim_token=?,lease_until=datetime('now','+10 minutes') WHERE id=?"),params![lease,id])?;
            job["phase"] = json!(phase);
            job["table"] = json!(table);
            job["lease"] = json!(lease);
            job["payload"] = payload;
            batch.push(job);
        }
    }
    tx.commit()?;
    Ok(batch)
}
async fn run(app: &App, m: Arc<modules::Module>) -> Result<()> {
    let copy = m.clone();
    let batch = db::run(&app.db, move |c| claim(c, &copy)).await?;
    for mut job in batch {
        let data = job["payload"].take();
        let ok = m
            .invoke(
                app,
                n(&job["user_id"]),
                s(&job["phase"]),
                s(&job["handler_name"]),
                data,
                s(&job["receipt"]),
            )
            .await
            .is_ok();
        db::run(&app.db,move|c|{
            let sql=format!("UPDATE {} SET state=CASE WHEN ?1 THEN 'completed' WHEN attempts>=8 THEN 'degraded' ELSE 'pending' END,
                completed_at=CASE WHEN ?1 THEN CURRENT_TIMESTAMP ELSE NULL END,last_error_code=CASE WHEN ?1 THEN NULL ELSE 'module_unavailable' END,
                claim_token=NULL,lease_until=NULL,next_attempt_at=datetime('now','+'||min(3600,15*(1<<min(8,attempts)))||' seconds') WHERE id=?2 AND claim_token=?3",s(&job["table"]));
            c.execute(&sql,params![ok,n(&job["id"]),s(&job["lease"])])?;
            Ok(())
        }).await?;
    }
    Ok(())
}
pub async fn work(app: App) {
    loop {
        for m in app.modules.values() {
            if run(&app, m.clone()).await.is_err() {
                tracing::warn!(id = m.id, "module queue deferred")
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
}
