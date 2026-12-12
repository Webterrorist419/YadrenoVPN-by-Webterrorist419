use crate::*;
use tokio::time::{Duration, sleep};

fn cleanup(c: &mut Connection) -> Result<()> {
    uploads::clean(c)?;
    let tx = c.transaction()?;
    tx.execute_batch("DELETE FROM account_link_requests WHERE expires_at<unixepoch()-86400;
        DELETE FROM account_email_tokens WHERE expires_at<unixepoch()-86400;
        DELETE FROM auth_challenges WHERE expires_at<unixepoch()-86400;
        DELETE FROM auth_rate_limits WHERE window_start<unixepoch()-86400;
        DELETE FROM account_sessions WHERE (expires_at<unixepoch()-86400 OR revoked_at<unixepoch()-86400)
        AND NOT EXISTS (SELECT 1 FROM account_link_requests WHERE session_hash=account_sessions.token_hash)
        AND NOT EXISTS (SELECT 1 FROM auth_challenges WHERE session_hash=account_sessions.token_hash);")?;
    tx.commit()?;
    Ok(())
}

async fn recover_keys(app: &App) -> Result<()> {
    let mut cursor = 0;
    loop {
        // Only replay requests whose complete, durable inputs are understood by this build.
        let batch=db::run(&app.db,move|c|rows(c,"SELECT a.rowid AS seq,a.user_id,a.kind,a.idempotency_key,a.request_json FROM account_operations a
            JOIN users u ON a.user_id=u.id AND u.deletion_pending=0 AND u.is_banned=0 AND u.merged_into_user_id IS NULL
            WHERE a.rowid>? AND a.result_json IS NULL AND a.created_at<unixepoch()-60
            AND a.kind IN('key.replace','key.configure','key.delete','key.device')
            AND json_type(a.request_json,'$.inputs.details')='object' ORDER BY a.rowid LIMIT 20",[cursor])).await?;
        if batch.is_empty() {
            break;
        }
        for v in batch {
            cursor = n(&v["seq"]);
            let req: Value = serde_json::from_str(s(&v["request_json"]))?;
            let result = keys::mutate(
                app,
                n(&v["user_id"]),
                n(&req["inputs"]["key_id"]),
                s(&v["kind"]).trim_start_matches("key."),
                req["inputs"]["details"].clone(),
                s(&v["idempotency_key"]).to_owned(),
            )
            .await;
            if result.is_err() {
                tracing::warn!("subscription change deferred")
            }
        }
    }
    Ok(())
}

async fn recover_orders(app: &App) -> Result<()> {
    let mut cursor = 0;
    loop {
        let batch=db::run(&app.db,move|c|rows(c,"SELECT p.id,p.user_id,p.order_id FROM payments p
            JOIN users u ON u.id=p.user_id AND u.deletion_pending=0 AND u.is_banned=0 AND u.merged_into_user_id IS NULL
            JOIN payment_order_terms t ON t.order_id=p.order_id AND t.version=1
            LEFT JOIN payment_provider_orders r ON r.order_id=p.order_id
            WHERE p.id>? AND p.origin_extension_id IS NULL AND p.created_at<datetime('now','-1 minute')
            AND ((p.status='pending' AND (p.provider_confirmed_at IS NOT NULL OR r.status='succeeded' OR (r.provider_payment_id IS NOT NULL AND p.payment_type NOT IN ('crypto','stars','cards') AND p.created_at>datetime('now','-24 hours'))))
                OR (p.status='paid' AND p.purpose='key_renewal' AND p.fulfillment_status='pending'))
            ORDER BY p.id LIMIT 20",[cursor])).await?;
        if batch.is_empty() {
            break;
        }
        for v in batch {
            cursor = n(&v["id"]);
            // Never initiate another invoice on a timer.
            if payment::process(app, n(&v["user_id"]), s(&v["order_id"]), "recover")
                .await
                .is_err()
            {
                tracing::warn!("order verification deferred");
            }
        }
    }
    Ok(())
}
async fn reconcile(app: &App) -> Result<()> {
    let tasks=db::run(&app.db,|c|rows(c,"SELECT key_id,user_id,'rename' AS task FROM panel_identity_renames WHERE state!='done' AND coalesce(next_attempt_at,0)<=unixepoch()
        UNION ALL SELECT x.host_key_id,k.user_id,'compose' FROM subscription_composition_sync x JOIN vpn_keys k ON k.id=x.host_key_id
        WHERE x.state IN ('pending','retrying') AND x.desired_revision>x.applied_revision AND (x.next_attempt_at IS NULL OR x.next_attempt_at<=CURRENT_TIMESTAMP)
        AND (x.lease_until IS NULL OR x.lease_until<=CURRENT_TIMESTAMP) LIMIT 64",[])).await?;
    for v in tasks {
        let (uid, kid) = (n(&v["user_id"]), n(&v["key_id"]));
        let _guard = keys::lock(uid).lock().await;
        if v["task"] == "rename" {
            let _ = identity::process(app, kid).await;
        } else {
            let _ = composition::sync(app, uid, kid).await;
        }
    }
    Ok(())
}

fn threshold(key: &Value) -> Option<i64> {
    let limit = n(&key["traffic_limit"]);
    let used = n(&key["traffic_used"]);
    let last = n(&key["traffic_notified_pct"]);
    if limit <= 0 || key["traffic_updated_at"].is_null() {
        return None;
    }
    [10, 5, 3, 2, 1, 0].into_iter().find(|p| {
        last > *p && i128::from((limit - used).max(0)) * 100 <= i128::from(*p) * i128::from(limit)
    })
}
fn notification(c: &Connection, uid: i64, kid: i64) -> Result<Option<(Value, i64, i64)>> {
    let v=one(c,"SELECT k.*,u.telegram_id,CASE WHEN k.first_use_duration_ms IS NULL THEN unixepoch(k.expires_at)
        WHEN k.panel_term_enabled=1 AND k.panel_term_checked_at>unixepoch()-360 THEN k.panel_term_expiry_ms/1000 END AS deadline,
        EXISTS(SELECT 1 FROM notification_log WHERE vpn_key_id=k.id AND sent_at=date('now')) AS sent
        FROM vpn_keys k JOIN users u ON u.id=k.user_id WHERE k.id=? AND k.user_id=? AND u.is_bot_blocked=0 AND u.is_banned=0 AND u.deletion_pending=0 AND u.telegram_id IS NOT NULL",[kid,uid])?;
    if v.is_null() {
        return Ok(None);
    }
    let days = setting(c, "notification_days")?.parse::<i64>().unwrap_or(3);
    let secs = n(&v["deadline"]) - now();
    if secs > 0 && secs <= days.saturating_mul(86400) && v["sent"] == 0 {
        return Ok(Some((v, -1, (secs + 86399) / 86400)));
    }
    Ok(threshold(&v).map(|p| (v, p, 0)))
}
async fn notify(app: &App, uid: i64, kid: i64) -> Result<()> {
    let Some((v, p, days)) = db::run(&app.db, move |c| notification(c, uid, kid)).await? else {
        return Ok(());
    };
    let template = db::run(&app.db, move |c| {
        setting(
            c,
            if p < 0 {
                "notification_text"
            } else {
                "traffic_notification_text"
            },
        )
    })
    .await?;
    let gb = |v: &Value| {
        s(&app.seed["format.traffic_gb"])
            .replace("%gb%", &format!("{:.2}", n(v) as f64 / 1073741824.0))
    };
    let msg = template
        .replace("%ключ_дней_до_окончания%", &days.to_string())
        .replace("%ключ_трафик_процент_остатка%", &p.to_string())
        .replace("%ключ_трафик_использовано%", &gb(&v["traffic_used"]))
        .replace("%ключ_трафик_лимит%", &gb(&v["traffic_limit"]))
        .replace("%ключ_имя%", &html(s(&v["custom_name"])));
    if msg.is_empty() {
        return Ok(());
    }
    let mut page = telegram::page(&msg, vec![]);
    if p < 0 {
        let mut actions =
            telegram::render(app, uid, "expiry_notification_actions", json!({"kid":kid}))
                .await
                .unwrap_or_default();
        if let Some(rows) = actions["reply_markup"]["inline_keyboard"].as_array_mut() {
            for btn in rows.iter_mut().filter_map(Value::as_array_mut).flatten() {
                if s(&btn["callback_data"]).contains("renew") {
                    btn["callback_data"] = json!(format!("renew:{kid}"))
                }
            }
            page["reply_markup"] = actions["reply_markup"].clone();
        }
    }
    telegram::deliver(app, n(&v["telegram_id"]), 0, page).await?;
    db::run(&app.db, move |c| {
        if p < 0 {
            c.execute(
                "INSERT OR IGNORE INTO notification_log(vpn_key_id,sent_at) VALUES(?,date('now'))",
                [kid],
            )?;
        } else {
            c.execute(
                "UPDATE vpn_keys SET traffic_notified_pct=? WHERE id=? AND user_id=?",
                [p, kid, uid],
            )?;
        }
        Ok(())
    })
    .await
}

async fn traffic(app: &App) -> Result<()> {
    traffic::refresh_all(app).await?;
    let days = db::run(&app.db, |c| {
        Ok(setting(c, "notification_days")?.parse::<i64>().unwrap_or(3))
    })
    .await?;
    let mut cursor = 0;
    loop {
        let batch=db::run(&app.db,move|c|rows(c,"SELECT k.id,k.user_id FROM vpn_keys k JOIN users u ON u.id=k.user_id LEFT JOIN servers s ON s.id=k.server_id
            WHERE k.id>? AND (s.is_active=1 OR k.server_id IS NULL) AND u.is_banned=0 AND u.deletion_pending=0
            AND u.telegram_id IS NOT NULL AND u.is_bot_blocked=0
            AND ((unixepoch(k.expires_at) BETWEEN unixepoch()+1 AND unixepoch()+?*86400
                AND NOT EXISTS(SELECT 1 FROM notification_log x WHERE x.vpn_key_id=k.id AND x.sent_at=date('now')))
                OR (k.traffic_limit>0 AND k.traffic_used>=k.traffic_limit*0.9 AND k.traffic_notified_pct>0))
            AND NOT EXISTS(SELECT 1 FROM panel_identity_renames r WHERE r.key_id=k.id AND r.state!='done')
            ORDER BY k.id LIMIT 64",[cursor,days])).await?;
        if batch.is_empty() {
            break;
        }
        for row in batch {
            let (uid, kid) = (n(&row["user_id"]), n(&row["id"]));
            cursor = kid;
            let Ok(_lock) = keys::lock(uid).try_lock() else {
                continue;
            };
            let _ = notify(app, uid, kid).await;
        }
    }
    Ok(())
}
pub fn start(app: App) {
    tokio::spawn(backup::daily(app.clone()));
    if !app.modules.is_empty() {
        tokio::spawn(module_jobs::work(app.clone()));
    }
    for (job, delay) in [
        ("keys", 60),
        ("orders", 90),
        ("rewards", 30),
        ("links", 30),
        ("policy", 60),
        ("traffic", 240),
        ("cleanup", 3600),
        ("retire", 3600),
    ] {
        let state = app.clone();
        tokio::spawn(async move {
            loop {
                let outcome = match job {
                    "keys" => recover_keys(&state).await,
                    "orders" => recover_orders(&state).await,
                    "rewards" => rewards::reconcile(&state).await,
                    "links" => reconcile(&state).await,
                    "policy" => policy::run(&state).await,
                    "retire" => {
                        async {
                            lifecycle::cleanup(&state).await?;
                            coupons::send(&state).await
                        }
                        .await
                    }
                    "traffic" => traffic(&state).await,
                    _ => db::run(&state.db, cleanup).await,
                };
                if outcome.is_err() {
                    tracing::warn!(job, "maintenance task deferred")
                }
                sleep(Duration::from_secs(delay)).await;
            }
        });
    }
}
#[test]
fn notification_deduplication() -> Result<()> {
    let mut c = db::open(Path::new(":memory:"), "ru")?;
    cleanup(&mut c)?;
    let uid = db::user(&c, &json!({"id":200}), "")?;
    c.execute("INSERT INTO vpn_keys(user_id,tariff_id,expires_at,traffic_used,traffic_limit,traffic_updated_at) VALUES(?,1,datetime('now','+1 day'),95,100,CURRENT_TIMESTAMP)",[uid])?;
    let kid = c.last_insert_rowid();
    assert_eq!(notification(&c, uid, kid)?.unwrap().1, -1);
    c.execute(
        "INSERT INTO notification_log(vpn_key_id,sent_at) VALUES(?,date('now'))",
        [kid],
    )?;
    assert_eq!(notification(&c, uid, kid)?.unwrap().1, 10);
    c.execute("UPDATE vpn_keys SET traffic_notified_pct=5", [])?;
    assert!(notification(&c, uid, kid)?.is_none());
    Ok(())
}
