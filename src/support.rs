//! Telegram support threads. Only the original customer or the assigned admin
//! can continue an existing conversation; media are relayed through copyMessage.
use crate::*;
use telegram::{btn, call, page, remember};
const CLOSED: &str = "support_thread_unavailable";

fn content(msg: &Value) -> (String, String, String) {
    let text = msg["text"].as_str().unwrap_or(s(&msg["caption"]));
    for field in [
        "photo",
        "document",
        "video",
        "voice",
        "audio",
        "animation",
        "video_note",
        "sticker",
    ] {
        let item = msg[field]
            .as_array()
            .and_then(|v| v.last())
            .unwrap_or(&msg[field]);
        if let Some(file) = item["file_id"].as_str() {
            return (html(text), field.into(), file.into());
        }
    }
    (html(text), String::new(), String::new())
}
pub async fn receive(
    app: &App,
    uid: i64,
    chat: i64,
    thread: i64,
    msg: &Value,
) -> Result<&'static str> {
    let mid = n(&msg["message_id"]);
    let (text, kind, file) = content(msg);
    if text.is_empty() && file.is_empty() {
        return Ok("support_format_unsupported");
    }
    let (tid,sid,assigned,user)=db::run(&app.db,move|c|{
        let tx=c.transaction()?;
        let user=one(&tx,"SELECT id,username,first_name FROM users WHERE id=? AND telegram_id=? AND is_banned=0 AND deletion_pending=0",[uid,chat])?;
        require(!user.is_null(),CLOSED)?;
        let tid=if thread==0{
            tx.execute("INSERT INTO support_threads(user_id,user_telegram_id,initiator_type) VALUES(?,?,'user')",[uid,chat])?;
            tx.last_insert_rowid()
        }else{thread};
        let row=one(&tx,"UPDATE support_threads SET last_message_at=CURRENT_TIMESTAMP,updated_at=CURRENT_TIMESTAMP WHERE id=? AND user_id=? AND user_telegram_id=? AND channel='telegram' AND status='open' RETURNING assigned_admin_id",[tid,uid,chat])?;
        require(!row.is_null(),CLOSED)?;
        tx.execute("INSERT INTO support_messages(thread_id,sender_type,sender_telegram_id,text_html,source_chat_id,source_message_id,media_type,media_file_id) VALUES(?,'user',?,?,?,?,NULLIF(?,''),NULLIF(?,''))",params![tid,chat,text,chat,mid,kind,file])?;
        let sid=tx.last_insert_rowid();
        tx.commit()?;Ok((tid,sid,n(&row["assigned_admin_id"]),user))
    }).await?;
    let label = s(&user["username"]);
    let name = if label.is_empty() {
        html(s(&user["first_name"]))
    } else {
        format!("@{}", html(label))
    };
    let mut delivered = false;
    for &admin in &app.cfg.admin_ids {
        if app.cfg.admin_ids.contains(&assigned) && assigned != admin {
            continue;
        }
        let Ok(sent) = call(
            app,
            "copyMessage",
            json!({"chat_id":admin,"from_chat_id":chat,"message_id":mid}),
        )
        .await
        else {
            continue;
        };
        let kb = vec![vec![
            btn(
                s(&app.seed["page.support_admin_notification.button.btn_admin_support_reply"]),
                &format!("admin_reply:{tid}"),
            ),
            btn("🕘", &format!("admin_ticket:view:{tid}:0")),
        ]];
        let mut card = page(
            &format!("💬 <b>#{tid}</b> · {name}\nTelegram ID <code>{chat}</code>"),
            kb,
        );
        card["chat_id"] = json!(admin);
        let Ok(reply) = call(app, "sendMessage", card).await else {
            continue;
        };
        db::run(&app.db,move|c|{
            c.execute("INSERT INTO support_admin_notifications(thread_id,admin_telegram_id,card_message_id,copy_message_id,support_message_id) VALUES(?,?,?,?,?)",[tid,admin,n(&reply["message_id"]),n(&sent["message_id"]),sid])?;
            Ok(())
        }).await?;
        delivered = true;
    }
    Ok(if delivered {
        "support_sent"
    } else {
        "support_failed"
    })
}

async fn claim(app: &App, admin: i64, tid: i64) -> Result<i64> {
    let admins = app.cfg.admin_ids.clone();
    let (dest,notices,delete)=db::run(&app.db,move|c|{
        let tx=c.transaction()?;
        let row=one(&tx,"UPDATE support_threads SET assigned_admin_id=?1,updated_at=CURRENT_TIMESTAMP WHERE id=?2 AND channel='telegram' AND status='open'
            AND (assigned_admin_id IS NULL OR assigned_admin_id=?1 OR assigned_admin_id NOT IN(SELECT value FROM json_each(?3)))
            AND EXISTS(SELECT 1 FROM users u WHERE u.id=support_threads.user_id AND u.is_banned=0 AND u.deletion_pending=0 AND u.telegram_id=support_threads.user_telegram_id)
            RETURNING user_telegram_id",params![admin,tid,json!(admins).to_string()])?;
        require(n(&row["user_telegram_id"])>0,CLOSED)?;
        let notices=rows(&tx,"SELECT * FROM support_admin_notifications WHERE thread_id=? AND is_active=1 AND admin_telegram_id<>?",[tid,admin])?;
        let delete=setting(&tx,"support_claim_cleanup_mode")?=="delete_message";
        tx.commit()?;Ok((n(&row["user_telegram_id"]),notices,delete))
    }).await?;
    for notice in notices {
        let chat = n(&notice["admin_telegram_id"]);
        let mid = n(&notice["card_message_id"]);
        let result = if delete {
            call(
                app,
                "deleteMessages",
                json!({"chat_id":chat,"message_ids":[mid,notice["copy_message_id"]]}),
            )
            .await
        } else {
            call(
                app,
                "editMessageReplyMarkup",
                json!({"chat_id":chat,"message_id":mid,"reply_markup":{"inline_keyboard":[]}}),
            )
            .await
        };
        if result.is_ok() {
            db::run(&app.db, move |c| {
                c.execute(
                    "UPDATE support_admin_notifications SET is_active=0 WHERE id=?",
                    [n(&notice["id"])],
                )?;
                Ok(())
            })
            .await?;
        }
    }
    Ok(dest)
}

pub async fn admin(
    app: &App,
    admin: i64,
    args: &[&str],
    msg: &Value,
    prev: &Value,
) -> Result<Value> {
    let op = if args[0] == "admin_ticket" {
        args.get(1).copied().unwrap_or("list")
    } else {
        args[0]
    };
    let arg = |pos: usize| {
        args.get(pos)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or_default()
    };
    let tid = arg(if args[0] == "admin_ticket" { 2 } else { 1 });
    let offset = arg(3).clamp(0, 1000000);
    let mut kb = vec![];
    let mut title = "💬 Поддержка".to_owned();
    match op {
        "admin_reply" | "contact" => {
            let next = if op == "contact" {
                let target=db::run(&app.db,move|c|one(c,"SELECT telegram_id FROM users WHERE id=? AND is_banned=0 AND deletion_pending=0",[tid])).await?;
                require(n(&target["telegram_id"]) > 0, CLOSED)?;
                format!("admin_ticket:write:{tid}")
            } else {
                claim(app, admin, tid).await?;
                format!("admin_answer:{tid}")
            };
            remember(app, admin, json!({"next":next})).await;
            title = s(&app.seed["page.support_reply_start.text"]).into();
        }
        "admin_answer" | "write" => {
            require(prev["next"] == args.join(":"), "access_denied")?;
            let (text, kind, file) = content(msg);
            require(!text.is_empty() || !file.is_empty(), "invalid_request")?;
            let tid = if op == "write" {
                db::run(&app.db,move|c|{
                    let v=one(c,"INSERT INTO support_threads(user_id,user_telegram_id,initiator_type,initiator_admin_id,assigned_admin_id)
                      SELECT id,telegram_id,'admin',?1,?1 FROM users WHERE id=?2 AND is_banned=0 AND deletion_pending=0 AND telegram_id>0 RETURNING id",[admin,tid])?;
                    Ok(n(&v["id"]))
                }).await?
            } else {
                tid
            };
            let dest = claim(app, admin, tid).await?;
            let mid = n(&msg["message_id"]);
            let sent=call(app,"copyMessage",json!({"chat_id":dest,"from_chat_id":admin,"message_id":mid,"reply_markup":{"inline_keyboard":[[btn(s(&app.seed["page.support_reply.button.btn_support_reply"]),&format!("support_reply:{tid}"))],[telegram::home(app)]]}})).await?;
            db::run(&app.db,move|c|{
                let tx=c.transaction()?;
                tx.execute("INSERT INTO support_messages(thread_id,sender_type,sender_telegram_id,recipient_telegram_id,text_html,source_chat_id,source_message_id,delivered_message_id,media_type,media_file_id)
                    VALUES(?,'admin',?,?,?,?,?,?,NULLIF(?,''),NULLIF(?,''))",params![tid,admin,dest,text,admin,mid,n(&sent["message_id"]),kind,file])?;
                tx.execute("UPDATE support_threads SET last_message_at=CURRENT_TIMESTAMP WHERE id=?",[tid])?;
                tx.commit()?;Ok(())
            }).await?;
            title = format!("✅ #{tid}");
            kb.push(vec![btn("🕘", &format!("admin_ticket:view:{tid}:0"))]);
        }
        "view" => {
            let (info,items)=db::run(&app.db,move|c|Ok((one(c,"SELECT * FROM support_threads WHERE id=? AND channel='telegram'",[tid])?,
                rows(c,"SELECT * FROM support_messages WHERE thread_id=? ORDER BY id DESC LIMIT 7 OFFSET ?",[tid,offset])?))).await?;
            require(!info.is_null(), CLOSED)?;
            title = format!(
                "💬 <b>#{tid}</b> · {} · {}",
                info["user_telegram_id"],
                html(s(&info["status"]))
            );
            for item in items.iter().take(6).rev() {
                let raw = s(&item["text_html"])
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&amp;", "&");
                title.push_str(&format!(
                    "\n\n{} · {} {}\n{}",
                    if item["sender_type"] == "admin" {
                        "👨‍💻"
                    } else {
                        "👤"
                    },
                    html(s(&item["created_at"])),
                    html(s(&item["media_type"])),
                    html(&raw.chars().take(430).collect::<String>())
                ));
            }
            if items.len() > 6 {
                kb.push(vec![btn(
                    "Ранее",
                    &format!("admin_ticket:view:{tid}:{}", offset + 6),
                )]);
            }
            if offset > 0 {
                kb.push(vec![btn(
                    "Позже",
                    &format!("admin_ticket:view:{tid}:{}", (offset - 6).max(0)),
                )]);
            }
            if info["status"] == "open"
                && (info["assigned_admin_id"].is_null() || info["assigned_admin_id"] == admin)
            {
                kb.push(vec![
                    btn("Ответить", &format!("admin_reply:{tid}")),
                    btn("Закрыть", &format!("admin_ticket:close:{tid}")),
                ]);
                if info["assigned_admin_id"] == admin {
                    kb.push(vec![btn(
                        "Снять назначение",
                        &format!("admin_ticket:release:{tid}"),
                    )]);
                }
            }
            kb.push(vec![btn("👤", &format!("admin_user:{}", info["user_id"]))]);
        }
        "close" | "release" => {
            let close = op == "close";
            db::run(&app.db,move|c|{
                require(c.execute("UPDATE support_threads SET status=CASE WHEN ?1 THEN 'closed' ELSE 'open' END,assigned_admin_id=CASE WHEN ?1 THEN assigned_admin_id ELSE NULL END,updated_at=CURRENT_TIMESTAMP
                    WHERE id=?2 AND channel='telegram' AND status='open' AND (assigned_admin_id IS NULL OR assigned_admin_id=?3)",params![close,tid,admin])?==1,CLOSED)
            }).await?;
            title = "✅".to_string();
        }
        "list" => {
            let items=db::run(&app.db,move|c|rows(c,"SELECT id,user_telegram_id,assigned_admin_id,status FROM support_threads WHERE channel='telegram' AND (?1=0 OR user_id=?1)
                ORDER BY status='open' DESC,last_message_at DESC,id DESC LIMIT 16 OFFSET ?2",[tid,offset])).await?;
            for t in items.iter().take(15) {
                kb.push(vec![btn(
                    &format!(
                        "{} #{} · {} · {}",
                        if t["status"] == "open" { "🟢" } else { "⚪" },
                        t["id"],
                        t["user_telegram_id"],
                        t["assigned_admin_id"]
                            .as_i64()
                            .map(|v| v.to_string())
                            .unwrap_or_default()
                    ),
                    &format!("admin_ticket:view:{}:0", t["id"]),
                )]);
            }
            if offset > 0 {
                kb.push(vec![btn(
                    "◀",
                    &format!("admin_ticket:list:{tid}:{}", (offset - 15).max(0)),
                )]);
            }
            if items.len() > 15 {
                kb.push(vec![btn(
                    "▶",
                    &format!("admin_ticket:list:{tid}:{}", offset + 15),
                )]);
            }
            if tid > 0 {
                kb.push(vec![btn(
                    "Написать",
                    &format!("admin_ticket:contact:{tid}"),
                )]);
            }
        }
        _ => bail!(Fault(CLOSED)),
    }
    if op != "list" {
        kb.push(vec![btn("💬 Поддержка", "admin_ticket:list")]);
    }
    kb.push(vec![btn("⬅️", "admin_panel")]);
    Ok(page(&title, kb))
}
