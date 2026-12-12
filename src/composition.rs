use crate::*;
use panel::Panel;
use std::collections::BTreeSet;

pub fn candidates(c: &Connection, uid: i64, kid: i64) -> Result<Vec<Value>> {
    let key = api::owned(c, uid, kid)?;
    let mut list=rows(c,"SELECT k.id,k.custom_name,t.name AS tariff_name,s.name AS server_name,k.expires_at,s.panel_version
        FROM vpn_keys k JOIN tariffs t ON k.tariff_id=t.id JOIN servers s ON k.server_id=s.id
        JOIN tariff_groups g ON g.subscription_parent_group_id=t.group_id
        WHERE k.user_id=? AND k.id<>? AND g.id=? AND s.is_active=1
        AND coalesce(k.sub_id,'')!='' AND coalesce(k.panel_email,'')!=''
        AND (k.expires_at IS NULL OR datetime(k.expires_at)>CURRENT_TIMESTAMP)
        AND (k.first_use_duration_ms IS NULL OR (k.panel_term_enabled=1 AND k.panel_term_checked_at>unixepoch()-360 AND (k.panel_term_expiry_ms<0 OR k.panel_term_expiry_ms>unixepoch()*1000)))
        ORDER BY k.id",[uid,kid,n(&key["group_id"])])?;
    list.retain(|v| api::version(s(&v["panel_version"])) >= [3, 4, 0]);
    for item in &mut list {
        item.as_object_mut().unwrap().remove("panel_version");
    }
    Ok(list)
}

fn create(c: &Connection, uid: i64, kid: i64, host: i64) -> Result<Value> {
    let existing = one(
        c,
        "SELECT b.id,x.state FROM subscription_bindings b LEFT JOIN subscription_composition_sync x ON b.host_key_id=x.host_key_id WHERE b.host_key_id=? AND b.component_key_id=?",
        [host, kid],
    )?;
    if !existing.is_null() {
        return Ok(
            json!({"ok":true,"binding_id":existing["id"],"status":existing["state"],"applied":false,"already_applied":true,"error_code":null}),
        );
    }
    if !one(c,"SELECT 1 FROM subscription_bindings WHERE component_key_id=? AND source_namespace='core.group_parent'",[kid])?.is_null(){
        return Ok(json!({"ok":true,"status":"already_bound","applied":false,"already_applied":true}));
    }
    let cycle = one(
        c,
        "WITH RECURSIVE children(id) AS (SELECT ? UNION SELECT component_key_id FROM subscription_bindings JOIN children ON host_key_id=children.id) SELECT 1 FROM children WHERE id=?",
        [kid, host],
    )?;
    let error = if !cycle.is_null() {
        Some("cycle_detected")
    } else if !candidates(c, uid, kid)?.iter().any(|k| k["id"] == host) {
        Some("host_inactive")
    } else {
        None
    };
    if let Some(code) = error {
        return Ok(
            json!({"ok":false,"status":"rejected","error_code":code,"applied":false,"already_applied":false,"binding_id":null}),
        );
    }
    let random = token(16);
    c.execute("INSERT INTO subscription_bindings(host_key_id,component_key_id,source_namespace,managed_token) VALUES(?,?,'core.group_parent',?)",params![host,kid,random])?;
    let id = c.last_insert_rowid();
    c.execute(
        "UPDATE subscription_bindings SET managed_token=? WHERE id=?",
        params![format!("subscription-binding:{id}:{random}"), id],
    )?;
    Ok(
        json!({"ok":true,"status":"pending","binding_id":id,"applied":true,"already_applied":false,"error_code":null}),
    )
}

pub async fn bind(app: &App, uid: i64, kid: i64, host: i64, idem: String) -> Result<Value> {
    keys::validate_idem(&idem)?;
    require(host > 0, "invalid_request")?;
    let _guard = keys::lock(uid).lock().await;
    let v=db::run(&app.db,move|c|{
        let tx=c.transaction()?;
        api::owned(&tx,uid,kid)?;
        api::owned(&tx,uid,host)?;
        let prior=one(&tx,"SELECT id,request_json,result_json FROM account_operations WHERE user_id=? AND kind='key.host' AND idempotency_key=?",params![uid,idem])?;
        let inputs=json!({"key_id":kid,"host_id":host});
        if !prior.is_null(){
            let req:Value=serde_json::from_str(s(&prior["request_json"]))?;
            require(req["inputs"]==inputs,"idempotency_conflict")?;
            let mut out:Value=serde_json::from_str(prior["result_json"].as_str().ok_or(Fault("operation_pending"))?)?;
            out["operation_id"]=prior["id"].clone();
            return Ok(out)
        }
        let mut out=create(&tx,uid,kid,host)?;
        let op=token(24);
        tx.execute("INSERT INTO account_operations(id,user_id,kind,idempotency_key,fingerprint,request_json,result_json,created_at,completed_at) VALUES(?,?,'key.host',?,?,?,?,unixepoch(),unixepoch())",
            params![op,uid,idem,digest(inputs.to_string()),json!({"inputs":inputs}).to_string(),out.to_string()])?;
        out["operation_id"]=json!(op);
        tx.commit()?;Ok(out)
    }).await?;
    if v["status"] == "pending" {
        let _ = sync(app, uid, host).await;
    }
    Ok(v)
}

fn links(v: &Value) -> Result<Vec<Value>> {
    let field = v
        .get("externalLinks")
        .unwrap_or(&Panel::client(v)["externalLinks"]);
    let result: Vec<Value> = match field {
        Value::Null => vec![],
        Value::String(raw) if raw.is_empty() => vec![],
        Value::String(raw) => serde_json::from_str(raw)?,
        Value::Array(items) => items.clone(),
        _ => bail!(Fault("panel_unavailable")),
    };
    require(result.iter().all(Value::is_object), "panel_unavailable")?;
    Ok(result)
}
fn equivalent(wanted: &[Value], actual: &[Value]) -> bool {
    let mut remaining = actual.to_vec();
    for row in wanted {
        let Some(index) = remaining.iter().position(|v| {
            ["kind", "value", "remark"]
                .into_iter()
                .all(|key| row[key] == v[key])
        }) else {
            return false;
        };
        remaining.swap_remove(index);
    }
    remaining.is_empty()
}
fn merge(old: &[Value], managed: &BTreeSet<String>, desired: &[Value]) -> Vec<Value> {
    old.iter()
        .filter(|v| {
            !(v["kind"] == "subscription"
                && s(&v["remark"])
                    .strip_prefix("yadreno:")
                    .is_some_and(|x| managed.contains(x)))
        })
        .chain(desired.iter())
        .cloned()
        .collect()
}
async fn apply(app: &App, uid: i64, host: i64, sync: &Value) -> Result<()> {
    let (key,children)=db::run(&app.db,move|c|{
        let key=api::owned(c,uid,host)?;
        let children=rows(c,"SELECT k.id,k.user_id,k.server_id,k.panel_email,k.sub_id,b.managed_token FROM subscription_bindings b JOIN vpn_keys k ON b.component_key_id=k.id WHERE b.host_key_id=? ORDER BY b.id",[host])?;
        Ok((key,children))
    }).await?;
    require(
        api::version(s(&key["panel_version"])) >= [3, 4, 0],
        "panel_unavailable",
    )?;
    let panel = keys::connect(app, &key).await?;
    let email = s(&key["panel_email"]);
    let mut desired = vec![];
    let mut tokens = BTreeSet::new();
    for k in children {
        require(k["user_id"] == uid, "access_denied")?;
        let link = keys::connect(app, &k)
            .await?
            .subscription(s(&k["sub_id"]))
            .await?;
        let marker = s(&k["managed_token"]);
        tokens.insert(marker.to_owned());
        desired
            .push(json!({"kind":"subscription","remark":format!("yadreno:{marker}"),"value":link}));
    }
    let mut managed: BTreeSet<String> = serde_json::from_str(s(&sync["applied_tokens_json"]))?;
    managed.extend(tokens.iter().cloned());
    let current = panel.record(email).await?;
    require(
        !s(&key["sub_id"]).is_empty() && Panel::client(&current)["subId"] == key["sub_id"],
        "panel_identity_changed",
    )?;
    let old = links(&current)?;
    let combined = merge(&old, &managed, &desired);
    if !equivalent(&combined, &old) {
        panel
            .call(
                "POST",
                &format!("/panel/api/clients/{}/externalLinks", panel::encode(email)),
                json!({"externalLinks":combined}),
            )
            .await?;
        let updated = panel.record(email).await?;
        let actual = links(&updated)?;
        require(
            Panel::client(&updated)["subId"] == key["sub_id"] && equivalent(&combined, &actual),
            "panel_unavailable",
        )?;
    }
    let rev = n(&sync["desired_revision"]);
    let fingerprint =
        digest(json!([key["server_id"], key["panel_email"], key["sub_id"]]).to_string());
    db::run(&app.db,move|c|{
        c.execute("UPDATE subscription_composition_sync SET applied_revision=?,state=CASE WHEN desired_revision=? THEN 'synced' ELSE 'pending' END, applied_host_fingerprint=?,applied_tokens_json=?,last_attempt_at=CURRENT_TIMESTAMP,updated_at=CURRENT_TIMESTAMP,next_attempt_at=NULL,last_error_code=NULL,attempts=0 WHERE host_key_id=? AND applied_revision<=?",
            params![rev,rev,fingerprint,json!(tokens).to_string(),host,rev])?;
        Ok(())
    }).await
}
// Called while the account lock is held, never while a SQLite transaction is open.
pub async fn sync(app: &App, uid: i64, host: i64) -> Result<()> {
    let state=db::run(&app.db,move|c|one(c,"SELECT * FROM subscription_composition_sync WHERE host_key_id=? AND desired_revision>applied_revision AND (lease_until IS NULL OR lease_until<=CURRENT_TIMESTAMP)",[host])).await?;
    if state.is_null() {
        return Ok(());
    }
    if let Err(e) = apply(app, uid, host, &state).await {
        let rev = n(&state["desired_revision"]);
        db::run(&app.db,move|c|{
            c.execute("UPDATE subscription_composition_sync SET state='retrying',last_attempt_at=CURRENT_TIMESTAMP,attempts=attempts+1,next_attempt_at=datetime('now','+'||min(3600,30*(1<<min(attempts,7)))||' seconds'),last_error_code='panel_unavailable' WHERE host_key_id=? AND desired_revision=?",[host,rev])?;
            Ok(())
        }).await?;
        return Err(e);
    }
    Ok(())
}
#[test]
fn preserve_unmanaged_links() {
    let foreign = json!({"kind":"subscription","remark":"yadreno:other","value":"a"});
    let manual = json!({"kind":"link","remark":"yadreno:our","value":"b"});
    let obsolete = json!({"kind":"subscription","remark":"yadreno:our","value":"old"});
    let current = json!({"kind":"subscription","remark":"yadreno:our","value":"new"});
    let result = merge(
        &[foreign.clone(), manual.clone(), obsolete],
        &BTreeSet::from(["our".to_owned()]),
        std::slice::from_ref(&current),
    );
    assert_eq!(result, vec![foreign, manual, current]);
}
