//! Preserve cumulative counters when a replacement has a smaller panel allowance.
use crate::*;
use panel::{Panel, integer, truth};

fn totals(used: i64, limit: i64, panel_used: i64, panel_limit: i64) -> (i64, i64, bool) {
    if panel_limit == 0 {
        return (used.max(panel_used), 0, limit > 0);
    }
    let remaining = (panel_limit - panel_used).max(0);
    let consumed = used.max(panel_used).max(limit - remaining);
    (
        consumed,
        consumed.saturating_add(remaining),
        limit > 0 && remaining > (limit - used).max(0),
    )
}
fn save(c: &Connection, key: &Value, row: &Value, traffic: &Value, checked: i64) -> Result<bool> {
    let kid = n(&key["id"]);
    if row["subId"] != key["sub_id"]
        || row["email"] != key["panel_email"]
        || s(&row["subId"]).is_empty()
        || (!traffic["email"].is_null() && traffic["email"] != row["email"])
        || (!s(&traffic["subId"]).is_empty() && traffic["subId"] != row["subId"])
    {
        return Ok(false);
    }
    let Some(expiry) = row["expiryTime"].as_i64() else {
        return Ok(false);
    };
    let enabled = truth(&row["enable"]);
    let last = integer(&traffic["lastOnline"]);
    let last = if last > 100_000_000_000 {
        last / 1000
    } else {
        last
    };
    let bytes = traffic["up"]
        .as_i64()
        .zip(traffic["down"].as_i64())
        .filter(|(up, down)| *up >= 0 && *down >= 0)
        .map(|(a, b)| a.saturating_add(b));
    let cap = row["totalGB"]
        .as_i64()
        .or(traffic["total"].as_i64())
        .filter(|v| *v >= 0);
    let carried = n(&key["carried"]);
    let (used, limit, reset) = if let Some((bytes, cap)) = bytes.zip(cap) {
        let (u, l, r) = totals(
            n(&key["traffic_used"]).max(0),
            n(&key["traffic_limit"]).max(0),
            bytes.saturating_add(carried),
            if cap > 0 {
                cap.saturating_add(carried)
            } else {
                0
            },
        );
        (Some(u), Some(l), r)
    } else {
        (None, None, false)
    };
    let changed=c.execute("UPDATE vpn_keys SET
        panel_term_expiry_ms=?1,panel_term_enabled=?2,panel_term_checked_at=?3,
        expires_at=CASE WHEN first_use_duration_ms IS NULL THEN expires_at WHEN ?1>0 THEN datetime(?1/1000,'unixepoch') END,
        traffic_used=coalesce(?4,traffic_used),traffic_limit=coalesce(?5,traffic_limit),
        traffic_notified_pct=CASE WHEN ?6 THEN 100 ELSE traffic_notified_pct END,
        traffic_updated_at=CASE WHEN ?4 IS NOT NULL THEN CURRENT_TIMESTAMP ELSE traffic_updated_at END,
        panel_last_activity_at=CASE WHEN ?7>0 THEN max(coalesce(panel_last_activity_at,0),?7) ELSE panel_last_activity_at END
        WHERE id=?8 AND server_id=?9 AND sub_id=?10 AND panel_email=?11 AND coalesce(panel_term_checked_at,0)<=?3 AND coalesce(traffic_limit,0)=?12 AND coalesce(traffic_used,0)=?13
        AND NOT EXISTS(SELECT 1 FROM rust_key_sync s WHERE s.key_id=vpn_keys.id AND s.reset_stage!='')
        AND NOT EXISTS(SELECT 1 FROM payments p WHERE p.vpn_key_id=vpn_keys.id AND p.purpose='key_renewal' AND p.status='paid' AND p.fulfillment_status='pending')",
        params![expiry,enabled,checked,used,limit,reset,last,kid,n(&key["server_id"]),s(&key["sub_id"]),s(&key["panel_email"]),n(&key["traffic_limit"]),n(&key["traffic_used"])])?;
    if changed == 1
        && let Some((used, bytes)) = used.zip(bytes)
        && used - bytes != carried
    {
        c.execute(
            "INSERT OR REPLACE INTO rust_traffic_offsets(key_id,sub_id,carried) VALUES(?,?,?)",
            params![kid, s(&key["sub_id"]), used - bytes],
        )?;
    }
    Ok(changed == 1 && used.is_some())
}

pub async fn snapshot(panel: &Panel, app: &App, key: &Value) -> Result<bool> {
    let checked = now();
    let email = s(&key["panel_email"]);
    let v = panel.record(email).await?;
    let row = Panel::client(&v).clone();
    require(
        !v.is_null() && row["subId"] == key["sub_id"] && row["email"] == email,
        "panel_identity_changed",
    )?;
    let stats = panel
        .call(
            "GET",
            &format!("/panel/api/clients/traffic/{}", panel::encode(email)),
            Value::Null,
        )
        .await
        .unwrap_or_default();
    let k = key.clone();
    db::run(&app.db, move |c| save(c, &k, &row, &stats, checked)).await
}

fn apply_page(c: &mut Connection, sid: i64, checked: i64, items: &[Value]) -> Result<()> {
    let tx = c.transaction()?;
    let emails = json!(
        items
            .iter()
            .filter_map(|r| r["email"].as_str())
            .collect::<Vec<_>>()
    )
    .to_string();
    let keys=rows(&tx,"SELECT k.id,k.user_id,k.server_id,k.panel_email,k.sub_id,k.traffic_used,k.traffic_limit,(SELECT carried FROM rust_traffic_offsets o WHERE o.key_id=k.id AND o.sub_id=k.sub_id) AS carried FROM vpn_keys k
        JOIN users u ON u.id=k.user_id WHERE k.server_id=? AND u.deletion_pending=0 AND k.panel_email IN (SELECT value FROM json_each(?))
        AND NOT EXISTS(SELECT 1 FROM panel_identity_renames r WHERE r.key_id=k.id AND r.state!='done')
        AND NOT EXISTS(SELECT 1 FROM account_operations a WHERE a.user_id=k.user_id AND a.kind LIKE 'key.%' AND a.result_json IS NULL AND json_extract(a.request_json,'$.inputs.key_id')=k.id)",params![sid,emails])?;
    let mut seen = std::collections::BTreeMap::new();
    for item in items {
        if let Some(email) = item["email"].as_str() {
            require(seen.insert(email, item).is_none(), "panel_identity_changed")?;
        }
    }
    for k in keys {
        if let Some(row) = seen.get(s(&k["panel_email"])) {
            save(&tx, &k, row, &row["traffic"], checked)?;
        }
    }
    tx.commit()?;
    Ok(())
}
pub async fn scan(app: &App, srv: Value) -> Result<()> {
    let sid = n(&srv["id"]);
    let panel = Panel::connect(app, srv).await?;
    let mut count = 0;
    for page in 1..=10000 {
        let checked = now();
        let mut data = panel
            .call(
                "GET",
                &format!("/panel/api/clients/list/paged?page={page}&pageSize=200"),
                Value::Null,
            )
            .await?;
        let rows = data["items"]
            .as_array_mut()
            .ok_or(Fault("panel_unavailable"))?;
        let items = std::mem::take(rows);
        let len = items.len();
        count += len;
        let total = data["filtered"].as_u64().or(data["total"].as_u64());
        if len == 0 {
            break;
        }
        db::run(&app.db, move |c| apply_page(c, sid, checked, &items)).await?;
        if total.map_or(len < 200, |n| count as u64 >= n) {
            break;
        }
    }
    Ok(())
}

pub async fn refresh_all(app: &App) -> Result<()> {
    let servers=db::run(&app.db,|c|rows(c,"SELECT * FROM servers WHERE is_active=1 AND EXISTS(SELECT 1 FROM vpn_keys WHERE server_id=servers.id)",[])).await?;
    let mut tasks = tokio::task::JoinSet::new();
    for srv in servers {
        if tasks.len() >= 4 {
            tasks.join_next().await;
        }
        let app = app.clone();
        tasks.spawn(async move {
            if scan(&app, srv).await.is_err() {
                tracing::warn!("traffic scan deferred");
            }
        });
    }
    while tasks.join_next().await.is_some() {}
    Ok(())
}
#[test]
fn replacement_preserves_consumption() -> Result<()> {
    assert_eq!(totals(300, 1000, 70, 700), (370, 1000, false));
    assert_eq!(totals(370, 1000, 80, 1300), (370, 1590, true));
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    let uid = db::user(&c, &Value::Null, "")?;
    c.execute("INSERT INTO servers(name,host,port,web_base_path,login,password) VALUES('QA','localhost',19245,'/','','')",[])?;
    c.execute("INSERT INTO vpn_keys(user_id,server_id,tariff_id,panel_email,sub_id,first_use_duration_ms,traffic_limit,traffic_used) VALUES(?,1,1,'qa','sub',3600000,1000,300)",[uid])?;
    let mut item = json!({"email":"qa","subId":"sub","totalGB":700,"expiryTime":(now()+3600)*1000,"enable":true,"traffic":{"up":50,"down":20,"lastOnline":now()*1000}});
    apply_page(&mut c, 1, now(), &[item.clone()])?;
    let k = api::owned(&c, uid, 1)?;
    assert_eq!(k["traffic_used"], 370);
    assert_eq!(k["traffic_limit"], 1000);
    assert_eq!(k["carried"], 300);
    assert!(n(&k["deadline"]) > now());
    item["subId"] = json!("other");
    item["traffic"]["down"] = json!(820);
    apply_page(&mut c, 1, now(), &[item])?;
    assert_eq!(api::owned(&c, uid, 1)?["traffic_used"], 370);
    Ok(())
}
