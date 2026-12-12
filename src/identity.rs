use crate::*;
use panel::{Panel, encode};
use std::collections::BTreeSet;
const CHANGED: &str = "panel_identity_changed";

pub fn prefix(user: &Value) -> String {
    match user["telegram_id"].as_i64() {
        None => format!("site_{}_", n(&user["id"])),
        Some(tg) if s(&user["username"]).is_empty() => format!("user_{tg}_"),
        Some(_) => format!("user_{}_", s(&user["username"])),
    }
}

pub fn queue(c: &Connection, uid: i64) -> Result<()> {
    let user = one(
        c,
        "SELECT id,username,telegram_id FROM users WHERE id=? AND telegram_id IS NOT NULL",
        [uid],
    )?;
    if user.is_null() {
        return Ok(());
    }
    let pattern = regex::Regex::new(r"^site_[0-9]+_")?;
    for k in rows(
        c,
        "SELECT id,panel_email,server_id,sub_id FROM vpn_keys k WHERE user_id=? AND server_id IS NOT NULL AND sub_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM panel_identity_renames r WHERE r.key_id=k.id AND state!='done')",
        [uid],
    )? {
        let old = s(&k["panel_email"]);
        let Some(m) = pattern.find(old) else { continue };
        let kid = n(&k["id"]);
        let mut name = format!("{}{}", prefix(&user), &old[m.end()..]);
        if !one(c,"SELECT id FROM vpn_keys WHERE panel_email=? COLLATE NOCASE UNION ALL SELECT id FROM panel_identity_renames WHERE state!='done' AND new_email=? COLLATE NOCASE",[&name,&name])?.is_null(){
            name.push_str(&format!("_{kid}"));
        }
        c.execute("INSERT INTO panel_identity_renames(key_id,user_id,server_id,old_email,new_email,sub_id,created_at) VALUES(?,?,?,?,?,?,unixepoch())",params![kid,uid,n(&k["server_id"]),old,name,s(&k["sub_id"])])?;
    }
    Ok(())
}

pub fn payload(row: &Value) -> Result<Value> {
    let mut body = row.clone();
    if !s(&row["uuid"]).is_empty() {
        body["id"] = row["uuid"].clone();
    }
    if let Some(raw) = row["allowedIPs"].as_str() {
        body["allowedIPs"] = if raw.is_empty() {
            json!([])
        } else {
            serde_json::from_str(raw)?
        };
    }
    Ok(body)
}
fn verify(current: &Value, original: &Value) -> Result<()> {
    for attr in [
        "id",
        "uuid",
        "password",
        "auth",
        "secret",
        "privateKey",
        "publicKey",
        "preSharedKey",
        "subId",
    ] {
        require(original[attr] == current[attr], CHANGED)?;
    }
    Ok(())
}
async fn resume(app: &App, row: &Value) -> Result<()> {
    let (uid, kid, op) = (n(&row["user_id"]), n(&row["key_id"]), n(&row["id"]));
    let k = db::run(&app.db, move |c| api::owned(c, uid, kid)).await?;
    let (old, new) = (s(&row["old_email"]), s(&row["new_email"]));
    require(
        k["panel_email"] == old
            && k["server_id"] == row["server_id"]
            && k["sub_id"] == row["sub_id"]
            && !s(&k["sub_id"]).is_empty()
            && old != new,
        CHANGED,
    )?;
    let panel = keys::connect(app, &k).await?;
    let endpoint = Panel::endpoint(&panel.server);
    let src = panel.record(old).await?;
    let dest = panel.record(new).await?;
    require(src.is_null() != dest.is_null(), CHANGED)?;
    let snapshot: Value = if let Some(raw) = row["snapshot_json"].as_str() {
        serde_json::from_str(raw)?
    } else {
        require(Panel::client(&src)["subId"] == k["sub_id"], CHANGED)?;
        let snap = json!({"version":2,"endpoint":endpoint,"sub_id":k["sub_id"],"record":Panel::client(&src),"inbound_ids":Panel::ids(&src)});
        let raw = snap.to_string();
        db::run(&app.db,move|c|require(c.execute("UPDATE panel_identity_renames SET snapshot_json=? WHERE id=? AND snapshot_json IS NULL AND state!='done'",params![raw,op])?==1,CHANGED)).await?;
        snap
    };
    require(
        snapshot["endpoint"] == endpoint && snapshot["record"]["subId"] == k["sub_id"],
        CHANGED,
    )?;
    let ids: BTreeSet<i64> = if snapshot["version"] == 1 {
        snapshot["placements"]
            .as_array()
            .ok_or(Fault(CHANGED))?
            .iter()
            .map(|p| n(&p["inbound_id"]))
            .collect()
    } else {
        serde_json::from_value(snapshot["inbound_ids"].clone())?
    };
    require(ids.first().is_some_and(|x| *x > 0), CHANGED)?;
    let final_record = if !src.is_null() {
        let current = Panel::client(&src);
        verify(current, &snapshot["record"])?;
        require(current["email"] == old && Panel::ids(&src) == ids, CHANGED)?;
        let mut body = payload(current)?;
        body["email"] = json!(new);
        if !snapshot["expiry_time_ms"].is_null() {
            body["expiryTime"] = snapshot["expiry_time_ms"].clone();
        }
        let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        panel
            .call(
                "POST",
                &format!(
                    "/panel/api/clients/update/{}?inboundIds={list}",
                    encode(old)
                ),
                body,
            )
            .await?;
        require(panel.record(old).await?.is_null(), CHANGED)?;
        panel.record(new).await?
    } else {
        dest
    };
    let actual = Panel::client(&final_record);
    verify(actual, &snapshot["record"])?;
    require(
        actual["email"] == new && Panel::ids(&final_record) == ids,
        CHANGED,
    )?;
    let item = row.clone();
    db::run(&app.db,move|c|{
        let tx=c.transaction()?;
        require(tx.execute("UPDATE vpn_keys SET panel_email=? WHERE id=? AND user_id=? AND server_id=? AND sub_id=? AND panel_email=?",params![s(&item["new_email"]),kid,uid,n(&item["server_id"]),s(&item["sub_id"]),s(&item["old_email"])])?==1,CHANGED)?;
        if snapshot["source"]=="subscription_link" {
            tx.execute("INSERT INTO key_operation_log(vpn_key_id,user_id,operation_type,source,expires_after) SELECT id,user_id,'subscription_link','panel',expires_at FROM vpn_keys WHERE id=?",[kid])?;
        }
        tx.execute("UPDATE panel_identity_renames SET state='done',completed_at=unixepoch(),error_code=NULL,snapshot_json=NULL WHERE id=?",[op])?;
        if s(&item["new_email"]).starts_with("site_"){queue(&tx,uid)?}
        tx.commit()?;Ok(())
    }).await
}

// The caller holds the account lock. A persisted snapshot permits recovery after a panel write.
pub async fn process(app: &App, kid: i64) -> Result<bool> {
    let row = db::run(&app.db, move |c| {
        one(
            c,
            "SELECT * FROM panel_identity_renames WHERE key_id=? AND state!='done'",
            [kid],
        )
    })
    .await?;
    if row.is_null() {
        return Ok(true);
    }
    if resume(app, &row).await.is_ok() {
        return Ok(true);
    }
    let op = n(&row["id"]);
    db::run(&app.db,move|c|{
        c.execute("UPDATE panel_identity_renames SET attempts=attempts+1,error_code='panel_identity_unavailable',next_attempt_at=unixepoch()+min(3600,30*(1<<min(attempts,7))) WHERE id=? AND state!='done'",[op])?;
        Ok(false)
    }).await
}
